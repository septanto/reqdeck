//! Context-aware, pure JavaScript completion engine for `<file>.http.js` sidecars.
//!
//! Operates on UTF-8 byte offsets and pre-lexed [`Span`] slices from `highlight::js_spans`
//! so the editor can invoke it without char↔byte conversions or re-lexing.

pub use crate::code_editor::completion::{CompletionItem, CompletionKind, CompletionList};
use crate::{
    code_editor::{
        clamp_to_char_boundary,
        completion::{finish_list, match_score, score_snippet_completion},
    },
    highlight::{Span, TokenKind, is_js_ident_continue, span_at_byte},
    script::{
        catalog::{self, ApiDoc, ApiReceiver, expand_snippet, registered_request_ids},
        hooks::HookSlot,
    },
};
use fuzzy_matcher::skim::SkimMatcherV2;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

/// External workspace context supplied to [`complete`].
#[derive(Clone, Copy, Debug, Default)]
pub struct CompletionContext<'a> {
    /// `# @name` request IDs from the paired `.http` file (in file order).
    pub paired_request_ids: &'a [String],
    /// Known variable names (session, file `@var`, selected `env/*.env`) — names only, never values.
    pub known_vars: Option<&'a BTreeSet<String>>,
    /// Set when the source is only the body of one request hook, not a whole script.
    pub hook: Option<HookScope<'a>>,
}

/// The hook whose body is being completed.
#[derive(Clone, Copy, Debug)]
pub struct HookScope<'a> {
    pub slot: HookSlot,
    /// Parameter names, in order.
    pub params: &'a [String],
}

impl HookScope<'_> {
    fn receiver(&self, name: &str) -> Option<ApiReceiver> {
        if name.is_empty() {
            return None;
        }
        let receivers: &[ApiReceiver] = match self.slot {
            HookSlot::Before => &[ApiReceiver::Req, ApiReceiver::Ctx],
            HookSlot::After => &[ApiReceiver::Res, ApiReceiver::Req, ApiReceiver::Ctx],
        };
        let index = self.params.iter().position(|param| param == name)?;
        receivers.get(index).copied()
    }
}

const JS_TYPE_NAMES: &[&str] = &[
    "string",
    "number",
    "boolean",
    "object",
    "array",
    "null",
    "undefined",
    "function",
];

const JS_KEYWORDS: &[&str] = &[
    "const",
    "let",
    "function",
    "return",
    "if",
    "else",
    "for",
    "of",
    "in",
    "try",
    "catch",
    "throw",
    "new",
    "typeof",
    "true",
    "false",
    "null",
    "undefined",
];

/// Returns `true` when the cursor sits in a position that should auto-open the completion popup
/// after an edit (typing `.`, inside a known string-context call, inside `// @...`, or after
/// typing `>= 2` identifier characters in code).
pub fn should_auto_trigger(source: &str, cursor_byte: usize, spans: &[Span]) -> bool {
    should_auto_trigger_in_scope(source, cursor_byte, spans, None)
}

/// Like [`should_auto_trigger`], aware of an enclosing card hook's parameter scope.
pub fn should_auto_trigger_in_scope(
    source: &str,
    cursor_byte: usize,
    spans: &[Span],
    hook: Option<HookScope<'_>>,
) -> bool {
    let cursor = clamp_to_char_boundary(source, cursor_byte);
    if cursor == 0 {
        return false;
    }

    if let Some(span) = span_covering_or_ending(spans, cursor) {
        match span.kind {
            TokenKind::Comment => {
                return hook.is_none() && comment_directive_range(source, cursor, span).is_some();
            }
            TokenKind::String => {
                return string_call_context(source, spans, span, hook).is_some();
            }
            _ => {}
        }
    }

    // Trigger right after `.` in code.
    if source.as_bytes().get(cursor - 1) == Some(&b'.') {
        return true;
    }

    // Trigger after `.` + identifier prefix, or >= 2 identifier chars.
    let ident_start = ident_start_before(source, cursor);
    let ident_len = cursor - ident_start;
    if ident_len >= 2 {
        return true;
    }
    if ident_len >= 1 && ident_start > 0 {
        let before = source[..ident_start].trim_end();
        if before.ends_with('.') {
            return true;
        }
    }
    false
}

/// Compute ranked JS completions at `cursor_byte` using pre-lexed `spans` and `ctx`.
pub fn complete(
    source: &str,
    cursor_byte: usize,
    spans: &[Span],
    ctx: CompletionContext<'_>,
) -> Option<CompletionList> {
    let cursor = clamp_to_char_boundary(source, cursor_byte);

    // 1. Comment directive (`// @...`) or string literal context.
    if let Some(span) = span_covering_or_ending(spans, cursor) {
        if span.kind == TokenKind::Comment {
            // Directives only work at the top of the script file.
            let range =
                comment_directive_range(source, cursor, span).filter(|_| ctx.hook.is_none())?;
            let prefix = &source[range.clone()];
            return complete_directives(prefix, range);
        }
        if span.kind == TokenKind::String && cursor > span.range.start {
            // Check whether cursor is strictly inside the string (not after its closing quote).
            let inside_string =
                cursor < span.range.end || !is_closed_string(&source[span.range.clone()]);
            if inside_string {
                let call_ctx = string_call_context(source, spans, span, ctx.hook)?;
                let content_start = span.range.start + 1;
                let prefix = &source[content_start..cursor];
                let range = content_start..cursor;
                return complete_string_context(source, call_ctx, prefix, range, ctx);
            }
        }
    }

    // 2. Member access (`<receiver>.<prefix>`).
    let ident_start = ident_start_before(source, cursor);
    let prefix = &source[ident_start..cursor];
    let replace_range = ident_start..cursor;

    let before_ident = skip_trivia_backward(source, ident_start, spans);
    if before_ident > 0 && source.as_bytes()[before_ident - 1] == b'.' {
        let (receiver, is_negated_expect) =
            resolve_member_receiver(source, ident_start, spans, ctx.hook)?;
        return complete_members(receiver, is_negated_expect, prefix, replace_range);
    }

    // 3. Global / statement position.
    let indent = current_line_indent(source, ident_start);
    complete_globals_and_snippets(prefix, replace_range, indent, ctx.hook)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StringCallKind {
    RequestId,
    VarName,
    HeaderName,
    ExpectType,
}

fn ident_start_before(source: &str, cursor: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = cursor;
    while i > 0 && is_js_ident_continue(bytes[i - 1]) {
        i -= 1;
    }
    i
}

fn current_line_indent(source: &str, byte: usize) -> &str {
    let line_start = source[..byte].rfind('\n').map_or(0, |i| i + 1);
    let slice = &source[line_start..byte];
    let ws = slice
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    &slice[..ws]
}

fn span_covering_or_ending(spans: &[Span], cursor: usize) -> Option<&Span> {
    if cursor == 0 {
        return spans.first().filter(|s| s.range.start == 0);
    }
    let idx = spans.partition_point(|s| s.range.end < cursor);
    let span = spans.get(idx)?;
    if span.range.start <= cursor && cursor <= span.range.end {
        Some(span)
    } else {
        None
    }
}

fn is_closed_string(lit: &str) -> bool {
    let bytes = lit.as_bytes();
    if bytes.len() < 2 {
        return false;
    }
    let quote = bytes[0];
    if !matches!(quote, b'"' | b'\'' | b'`') || bytes[bytes.len() - 1] != quote {
        return false;
    }
    let escapes = bytes[1..bytes.len() - 1]
        .iter()
        .rev()
        .take_while(|&&b| b == b'\\')
        .count();
    escapes % 2 == 0
}

fn comment_directive_range(source: &str, cursor: usize, span: &Span) -> Option<Range<usize>> {
    // Directives are only recognized in leading `//` comments at the top of the file.
    let before = crate::strip_utf8_bom(&source[..span.range.start]);
    if before.lines().any(|line| {
        let t = line.trim();
        !t.is_empty() && !t.starts_with("//")
    }) {
        return None;
    }
    let comment_text = source.get(span.range.start..cursor)?;
    let trimmed = comment_text.trim_start();
    if !trimmed.starts_with("//") {
        return None;
    }
    let after_slashes = &trimmed[2..];
    let after_ws = after_slashes.trim_start();
    if !after_ws.starts_with('@') {
        return None;
    }
    let at_offset = cursor - after_ws.len();
    // Only complete the directive name itself (before any whitespace after `@name`).
    if after_ws.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }
    Some(at_offset..cursor)
}

fn complete_directives(prefix: &str, replace_range: Range<usize>) -> Option<CompletionList> {
    let matcher = SkimMatcherV2::default();
    let mut scored = Vec::new();
    for doc in catalog::all_directives() {
        let label = doc.name.to_owned();
        let Some(score) = match_score(&matcher, &label, prefix) else {
            continue;
        };
        let template = doc
            .insert_template
            .strip_prefix("// ")
            .unwrap_or(doc.insert_template);
        let expanded = expand_snippet(template, "", "\n");
        let (cursor_byte_offset, select_byte_len) = expanded.cursor_byte_span();
        scored.push((
            score,
            CompletionItem {
                label,
                kind: CompletionKind::Directive,
                detail: doc.range.to_owned(),
                doc: doc.summary.to_owned(),
                insert_text: expanded.text,
                cursor_byte_offset,
                select_byte_len,
            },
        ));
    }
    finish_list(replace_range, scored)
}

/// Skip whitespace and comments backward from `pos` (optionally bounded by `max_backscan` bytes)
/// and return the index immediately after the last non-trivia byte.
pub(super) fn skip_trivia_backward_bounded(
    source: &str,
    mut pos: usize,
    spans: &[Span],
    max_backscan: Option<usize>,
) -> usize {
    let bytes = source.as_bytes();
    let floor = max_backscan.map_or(0, |limit| pos.saturating_sub(limit));
    loop {
        while pos > floor && bytes[pos - 1].is_ascii_whitespace() {
            pos -= 1;
        }
        if pos <= floor {
            return floor;
        }
        let idx = spans.partition_point(|s| s.range.end < pos);
        if let Some(span) = spans.get(idx)
            && span.kind == TokenKind::Comment
            && span.range.start < pos
            && pos <= span.range.end
        {
            pos = span.range.start.max(floor);
            continue;
        }
        return pos;
    }
}

fn skip_trivia_backward(source: &str, pos: usize, spans: &[Span]) -> usize {
    skip_trivia_backward_bounded(source, pos, spans, None)
}

/// If `pos` sits right after `)`, walk backward to the matching `(` (skipping strings/comments,
/// optionally bounded by `max_backscan` bytes) and return the byte offset of `(`.
fn match_paren_backward_bounded(
    source: &str,
    close_paren_end: usize,
    spans: &[Span],
    max_backscan: Option<usize>,
) -> Option<usize> {
    let bytes = source.as_bytes();
    if close_paren_end == 0 || bytes[close_paren_end - 1] != b')' {
        return None;
    }
    let floor = max_backscan.map_or(0, |limit| close_paren_end.saturating_sub(limit));
    let mut depth = 1usize;
    let mut i = close_paren_end - 1;
    let mut span_idx = spans.partition_point(|s| s.range.start < i);
    while i > floor {
        i -= 1;
        while span_idx > 0 && spans[span_idx - 1].range.start > i {
            span_idx -= 1;
        }
        if span_idx > 0 {
            let span = &spans[span_idx - 1];
            if span.range.start <= i
                && i < span.range.end
                && matches!(span.kind, TokenKind::String | TokenKind::Comment)
            {
                if span.range.start < floor {
                    return None;
                }
                i = span.range.start;
                span_idx -= 1;
                continue;
            }
        }
        match bytes[i] {
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn string_call_context(
    source: &str,
    spans: &[Span],
    string_span: &Span,
    hook: Option<HookScope<'_>>,
) -> Option<StringCallKind> {
    let before_str = skip_trivia_backward(source, string_span.range.start, spans);
    if before_str == 0 || source.as_bytes()[before_str - 1] != b'(' {
        return None;
    }
    let call_end = skip_trivia_backward(source, before_str - 1, spans);
    let call_start = ident_start_before(source, call_end);
    let callee = &source[call_start..call_end];
    if callee.is_empty() {
        return None;
    }

    // Check if callee is a member call (`receiver.method(`) or bare call (`request(`).
    let before_callee = skip_trivia_backward(source, call_start, spans);
    if before_callee > 0 && source.as_bytes()[before_callee - 1] == b'.' {
        let (receiver, _) = resolve_member_receiver(source, call_start, spans, hook)?;
        return match (receiver, callee) {
            (ApiReceiver::Vars, "get" | "require" | "set" | "unset") => {
                Some(StringCallKind::VarName)
            }
            (
                ApiReceiver::Req | ApiReceiver::Res,
                "header" | "allHeaders" | "setHeader" | "addHeader" | "removeHeader",
            ) => Some(StringCallKind::HeaderName),
            (ApiReceiver::Expect, "toBeType") => Some(StringCallKind::ExpectType),
            _ => None,
        };
    }

    if hook.is_none() && callee == "request" {
        return Some(StringCallKind::RequestId);
    }
    None
}

fn complete_string_context(
    source: &str,
    call_ctx: StringCallKind,
    prefix: &str,
    replace_range: Range<usize>,
    ctx: CompletionContext<'_>,
) -> Option<CompletionList> {
    let matcher = SkimMatcherV2::default();
    let mut scored = Vec::new();

    match call_ctx {
        StringCallKind::RequestId => {
            let hooked = registered_request_ids(source);
            let mut seen = BTreeSet::new();
            for id in ctx.paired_request_ids {
                if !seen.insert(id.as_str()) {
                    continue;
                }
                let Some(base_score) = match_score(&matcher, id, prefix) else {
                    continue;
                };
                let already_hooked = hooked.contains(id);
                let score = if already_hooked {
                    base_score - 500
                } else {
                    base_score
                };
                scored.push((
                    score,
                    CompletionItem {
                        label: id.clone(),
                        kind: CompletionKind::RequestId,
                        detail: if already_hooked {
                            "already hooked".to_owned()
                        } else {
                            "# @name".to_owned()
                        },
                        doc: format!("Paired .http request `# @name {id}`"),
                        cursor_byte_offset: id.len(),
                        select_byte_len: 0,
                        insert_text: id.clone(),
                    },
                ));
            }
        }
        StringCallKind::VarName => {
            if let Some(known) = ctx.known_vars {
                for name in known {
                    let Some(score) = match_score(&matcher, name, prefix) else {
                        continue;
                    };
                    scored.push((
                        score,
                        CompletionItem {
                            label: name.clone(),
                            kind: CompletionKind::Variable,
                            detail: "variable".to_owned(),
                            doc: "Known variable name from session, file @var, or selected environment."
                                .to_owned(),
                            cursor_byte_offset: name.len(),
                            select_byte_len: 0,
                            insert_text: name.clone(),
                        },
                    ));
                }
            }
        }
        StringCallKind::HeaderName => {
            for doc in crate::http_lang::catalog::all_headers() {
                let Some(score) = match_score(&matcher, doc.name, prefix) else {
                    continue;
                };
                scored.push((
                    score,
                    CompletionItem {
                        label: doc.name.to_owned(),
                        kind: CompletionKind::Header,
                        detail: "HTTP header".to_owned(),
                        doc: doc.summary.to_owned(),
                        cursor_byte_offset: doc.name.len(),
                        select_byte_len: 0,
                        insert_text: doc.name.to_owned(),
                    },
                ));
            }
        }
        StringCallKind::ExpectType => {
            for &ty in JS_TYPE_NAMES {
                let Some(score) = match_score(&matcher, ty, prefix) else {
                    continue;
                };
                scored.push((
                    score,
                    CompletionItem {
                        label: ty.to_owned(),
                        kind: CompletionKind::Matcher,
                        detail: "expect(...).toBeType".to_owned(),
                        doc: format!("Assert value has runtime type `{ty}`."),
                        cursor_byte_offset: ty.len(),
                        select_byte_len: 0,
                        insert_text: ty.to_owned(),
                    },
                ));
            }
        }
    }

    finish_list(replace_range, scored)
}

/// Resolve the [`ApiReceiver`] before a `.` preceding `ident_start`.
/// Returns `(receiver, is_negated_expect)`.
pub(super) fn resolve_member_receiver_bounded(
    source: &str,
    ident_start: usize,
    spans: &[Span],
    hook: Option<HookScope<'_>>,
    max_backscan: Option<usize>,
) -> Option<(ApiReceiver, bool)> {
    let before_ident = skip_trivia_backward_bounded(source, ident_start, spans, max_backscan);
    if before_ident == 0 || source.as_bytes()[before_ident - 1] != b'.' {
        return None;
    }
    let recv_end = skip_trivia_backward_bounded(source, before_ident - 1, spans, max_backscan);
    if recv_end == 0 {
        return None;
    }

    // Chained `expect(...).`
    if source.as_bytes()[recv_end - 1] == b')' {
        if is_expect_call_ending_at_bounded(source, recv_end, spans, max_backscan) {
            return Some((ApiReceiver::Expect, false));
        }
        return None;
    }

    let recv_start = ident_start_before(source, recv_end);
    let recv_ident = &source[recv_start..recv_end];
    if recv_ident.is_empty() {
        return None;
    }

    // Chained `expect(...).not.`
    if recv_ident == "not" {
        let before_not = skip_trivia_backward_bounded(source, recv_start, spans, max_backscan);
        if before_not > 0 && source.as_bytes()[before_not - 1] == b'.' {
            let before_dot =
                skip_trivia_backward_bounded(source, before_not - 1, spans, max_backscan);
            if is_expect_call_ending_at_bounded(source, before_dot, spans, max_backscan) {
                return Some((ApiReceiver::Expect, true));
            }
        }
    }

    // Ensure the receiver isn't itself a property of another object (e.g. `foo.req.`).
    let before_recv = skip_trivia_backward_bounded(source, recv_start, spans, max_backscan);
    if before_recv > 0 && source.as_bytes()[before_recv - 1] == b'.' {
        return None;
    }

    if let Some(hook) = hook {
        if let Some(receiver) = hook.receiver(recv_ident) {
            return Some((receiver, false));
        }
        if let Some(receiver) = ApiReceiver::from_ident(recv_ident)
            && !matches!(
                receiver,
                ApiReceiver::Req | ApiReceiver::Res | ApiReceiver::Ctx
            )
        {
            return Some((receiver, false));
        }
        return None;
    }

    if let Some(receiver) = ApiReceiver::from_ident(recv_ident) {
        return Some((receiver, false));
    }

    // Check enclosing hook parameter aliases (e.g. `beforeEach((r, c) => { r. })`).
    let aliases = enclosing_hook_param_aliases(source, ident_start, spans);
    aliases
        .get(recv_ident)
        .copied()
        .map(|receiver| (receiver, false))
}

fn resolve_member_receiver(
    source: &str,
    ident_start: usize,
    spans: &[Span],
    hook: Option<HookScope<'_>>,
) -> Option<(ApiReceiver, bool)> {
    resolve_member_receiver_bounded(source, ident_start, spans, hook, None)
}

fn is_expect_call_ending_at_bounded(
    source: &str,
    close_paren_end: usize,
    spans: &[Span],
    max_backscan: Option<usize>,
) -> bool {
    let Some(open_paren) =
        match_paren_backward_bounded(source, close_paren_end, spans, max_backscan)
    else {
        return false;
    };
    let callee_end = skip_trivia_backward_bounded(source, open_paren, spans, max_backscan);
    let callee_start = ident_start_before(source, callee_end);
    &source[callee_start..callee_end] == "expect"
}

/// Scan enclosing hook callbacks (`beforeEach`, `afterEach`, `onError`, and `before`/`after`/
/// `onError` methods inside `request(...)`) to map renamed callback parameters to their
/// ReqDeck [`ApiReceiver`] types.
fn enclosing_hook_param_aliases(
    source: &str,
    cursor: usize,
    spans: &[Span],
) -> BTreeMap<String, ApiReceiver> {
    let mut aliases = BTreeMap::new();
    let bytes = source.as_bytes();
    let limit = cursor.min(bytes.len());

    let mut i = 0;
    while i < limit {
        // Skip strings & comments using spans.
        if let Some((_, span)) = span_at_byte(spans, i)
            && matches!(span.kind, TokenKind::String | TokenKind::Comment)
        {
            i = span.range.end;
            continue;
        }
        if !is_js_ident_continue(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < limit && is_js_ident_continue(bytes[i]) {
            i += 1;
        }
        let word = &source[start..i];
        let before_word = skip_trivia_backward(source, start, spans);
        if before_word > 0 && source.as_bytes()[before_word - 1] == b'.' {
            continue;
        }
        let param_receivers: &[Option<ApiReceiver>] = match word {
            "beforeEach" | "before" => &[Some(ApiReceiver::Req), Some(ApiReceiver::Ctx)],
            "afterEach" | "after" => &[
                Some(ApiReceiver::Res),
                Some(ApiReceiver::Req),
                Some(ApiReceiver::Ctx),
            ],
            "onError" => &[None, Some(ApiReceiver::Req), Some(ApiReceiver::Ctx)],
            _ => continue,
        };

        let Some((params, body_start, has_braces)) =
            parse_hook_callback_header(source, word, i, limit, spans)
        else {
            continue;
        };

        if body_contains_cursor(source, body_start, has_braces, limit, spans) {
            for (param, receiver) in params.into_iter().zip(param_receivers.iter().copied()) {
                if let Some(recv) = receiver {
                    aliases.insert(param, recv);
                }
            }
        }
    }

    aliases
}

fn skip_trivia_forward(source: &str, mut pos: usize, limit: usize, spans: &[Span]) -> usize {
    let bytes = source.as_bytes();
    while pos < limit {
        if bytes[pos].is_ascii_whitespace() {
            pos += 1;
            continue;
        }
        if let Some((_, span)) = span_at_byte(spans, pos)
            && span.kind == TokenKind::Comment
        {
            pos = span.range.end.min(limit);
            continue;
        }
        break;
    }
    pos
}

/// Parse parameter names + body start after a hook keyword (`beforeEach`, `after`, etc.).
fn parse_hook_callback_header(
    source: &str,
    keyword: &str,
    after_kw: usize,
    limit: usize,
    spans: &[Span],
) -> Option<(Vec<String>, usize, bool)> {
    let bytes = source.as_bytes();
    let mut pos = skip_trivia_forward(source, after_kw, limit, spans);
    if pos >= limit {
        return None;
    }

    let is_top_level = matches!(keyword, "beforeEach" | "afterEach")
        || (keyword == "onError" && bytes[pos] == b'(' && {
            // Distinguish `onError((err, req) => ...)` from object method `onError(err, req) { ... }`.
            let inner = skip_trivia_forward(source, pos + 1, limit, spans);
            inner < limit && (bytes[inner] == b'(' || source[inner..limit].starts_with("function"))
        });

    if is_top_level {
        if bytes[pos] != b'(' {
            return None;
        }
        pos = skip_trivia_forward(source, pos + 1, limit, spans);
    } else if bytes[pos] == b':' {
        // Object property `before: (r, c) => ...` or `before: function(r, c) { ... }`
        pos = skip_trivia_forward(source, pos + 1, limit, spans);
    }

    // Optional `function` keyword.
    if source[pos..limit].starts_with("function")
        && !source
            .as_bytes()
            .get(pos + "function".len())
            .is_some_and(|&b| is_js_ident_continue(b))
    {
        pos = skip_trivia_forward(source, pos + "function".len(), limit, spans);
    }

    // Parse parameter list: either `(a, b)` or single unparenthesized arrow param `r =>`.
    let params = if pos < limit && bytes[pos] == b'(' {
        let close = find_matching_close_paren(source, pos, limit, spans)?;
        let list = parse_param_names(&source[pos + 1..close]);
        pos = skip_trivia_forward(source, close + 1, limit, spans);
        list
    } else if pos < limit && is_js_ident_continue(bytes[pos]) {
        let start = pos;
        while pos < limit && is_js_ident_continue(bytes[pos]) {
            pos += 1;
        }
        let name = source[start..pos].to_owned();
        pos = skip_trivia_forward(source, pos, limit, spans);
        if !source[pos..limit].starts_with("=>") {
            return None;
        }
        vec![name]
    } else {
        return None;
    };

    // Optional `=>`
    if source[pos..limit].starts_with("=>") {
        pos = skip_trivia_forward(source, pos + 2, limit, spans);
        if pos < limit && bytes[pos] == b'{' {
            return Some((params, pos, true));
        }
        return Some((params, pos, false));
    }

    // Function/method body `{`
    if pos < limit && bytes[pos] == b'{' {
        return Some((params, pos, true));
    }

    None
}

fn find_matching_close_paren(
    source: &str,
    open_pos: usize,
    limit: usize,
    spans: &[Span],
) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut depth = 1usize;
    let mut i = open_pos + 1;
    while i < limit {
        if let Some((_, span)) = span_at_byte(spans, i)
            && matches!(span.kind, TokenKind::String | TokenKind::Comment)
        {
            i = span.range.end;
            continue;
        }
        match bytes[i] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn parse_param_names(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|part| {
            let trimmed = part.trim();
            let end = trimmed
                .bytes()
                .take_while(|&b| is_js_ident_continue(b))
                .count();
            trimmed[..end].to_owned()
        })
        .collect()
}

fn body_contains_cursor(
    source: &str,
    body_start: usize,
    has_braces: bool,
    cursor: usize,
    spans: &[Span],
) -> bool {
    let bytes = source.as_bytes();
    if has_braces {
        let mut depth = 0usize;
        let mut i = body_start;
        while i < cursor {
            if let Some((_, span)) = span_at_byte(spans, i)
                && matches!(span.kind, TokenKind::String | TokenKind::Comment)
            {
                i = span.range.end;
                continue;
            }
            match bytes[i] {
                b'{' => depth += 1,
                b'}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return false;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        depth > 0
    } else {
        // Expression-bodied arrow: active until an unmatched `)` or `;` or `,`.
        let mut paren_depth = 0usize;
        let mut i = body_start;
        while i < cursor {
            if let Some((_, span)) = span_at_byte(spans, i)
                && matches!(span.kind, TokenKind::String | TokenKind::Comment)
            {
                i = span.range.end;
                continue;
            }
            match bytes[i] {
                b'(' | b'[' | b'{' => paren_depth += 1,
                b')' | b']' | b'}' => {
                    if paren_depth == 0 {
                        return false;
                    }
                    paren_depth -= 1;
                }
                b';' | b',' if paren_depth == 0 => return false,
                _ => {}
            }
            i += 1;
        }
        true
    }
}

fn complete_members(
    receiver: ApiReceiver,
    is_negated_expect: bool,
    prefix: &str,
    replace_range: Range<usize>,
) -> Option<CompletionList> {
    let matcher = SkimMatcherV2::default();
    let mut scored = Vec::new();
    for doc in catalog::all_api_docs() {
        if doc.receiver != receiver {
            continue;
        }
        if is_negated_expect && doc.name == "not" {
            continue;
        }
        let Some(score) = match_score(&matcher, doc.name, prefix) else {
            continue;
        };
        scored.push((score, api_doc_to_item(doc)));
    }
    finish_list(replace_range, scored)
}

fn complete_globals_and_snippets(
    prefix: &str,
    replace_range: Range<usize>,
    indent: &str,
    hook: Option<HookScope<'_>>,
) -> Option<CompletionList> {
    let matcher = SkimMatcherV2::default();
    let mut scored = Vec::new();

    for doc in catalog::all_api_docs() {
        if doc.receiver != ApiReceiver::Global || (hook.is_some() && doc.is_top_level()) {
            continue;
        }
        let Some(score) = match_score(&matcher, doc.name, prefix) else {
            continue;
        };
        scored.push((score + 200, api_doc_to_item(doc)));
    }

    for snippet in catalog::all_snippets() {
        if let Some(hook) = hook
            && (!snippet.slots.contains(&hook.slot) || snippet.missing_param(hook.params).is_some())
        {
            continue;
        }
        if let Some((score, item)) = score_snippet_completion(
            &matcher,
            prefix,
            snippet.trigger,
            snippet.label,
            snippet.description,
            snippet.body,
            indent,
        ) {
            scored.push((score + 100, item));
        }
    }

    for &kw in JS_KEYWORDS {
        let Some(score) = match_score(&matcher, kw, prefix) else {
            continue;
        };
        scored.push((
            score,
            CompletionItem {
                label: kw.to_owned(),
                kind: CompletionKind::Keyword,
                detail: "keyword".to_owned(),
                doc: String::new(),
                cursor_byte_offset: kw.len(),
                select_byte_len: 0,
                insert_text: kw.to_owned(),
            },
        ));
    }

    finish_list(replace_range, scored)
}

fn api_doc_to_item(doc: &ApiDoc) -> CompletionItem {
    let is_callable = doc.signature.contains('(');
    let kind = if doc.receiver == ApiReceiver::Expect {
        CompletionKind::Matcher
    } else if is_callable {
        CompletionKind::Function
    } else {
        CompletionKind::Property
    };

    let (insert_text, cursor_byte_offset) = if is_callable {
        let zero_arg = doc.signature.ends_with("()");
        let text = format!("{}()", doc.name);
        let caret = if zero_arg { text.len() } else { text.len() - 1 };
        (text, caret)
    } else {
        let text = doc.name.to_owned();
        let caret = text.len();
        (text, caret)
    };

    let detail = doc
        .return_type
        .map(|ret| format!("{} -> {ret}", doc.signature))
        .unwrap_or_else(|| doc.signature.to_owned());

    let doc_text = match doc.note {
        Some(note) => format!("{} ({note})", doc.summary),
        None => doc.summary.to_owned(),
    };

    CompletionItem {
        label: doc.name.to_owned(),
        kind,
        detail,
        doc: doc_text,
        insert_text,
        cursor_byte_offset,
        select_byte_len: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::highlight::js_spans;

    #[test]
    fn member_completions_for_direct_receivers_and_expect_chains() {
        let src = "beforeEach((req, ctx) => { req.set });";
        let spans = js_spans(src);
        let cursor = src.find("set").unwrap() + 3;
        let list = complete(src, cursor, &spans, CompletionContext::default()).unwrap();
        assert_eq!(list.replace_range, (cursor - 3)..cursor);
        let labels: Vec<&str> = list.items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels.contains(&"setHeader"));
        assert!(labels.contains(&"setQuery"));
        assert!(labels.contains(&"setBody"));

        // Chained `expect(res.status).to`
        let src2 = "expect(res.status).to";
        let spans2 = js_spans(src2);
        let list2 = complete(src2, src2.len(), &spans2, CompletionContext::default()).unwrap();
        let labels2: Vec<&str> = list2.items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels2.contains(&"toBe"));
        assert!(labels2.contains(&"toEqual"));

        // Chained `expect(res.status).not.` excludes `not`.
        let src3 = "expect(res.status).not.";
        let spans3 = js_spans(src3);
        let list3 = complete(src3, src3.len(), &spans3, CompletionContext::default()).unwrap();
        let labels3: Vec<&str> = list3.items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels3.contains(&"toBe"));
        assert!(!labels3.contains(&"not"));
    }

    #[test]
    fn member_completions_recognize_aliased_hook_parameters() {
        let src = "beforeEach((r, c) => {\n  r.set\n});\nafterEach((resp) => resp.js";
        let spans = js_spans(src);

        let r_cursor = src.find("r.set").unwrap() + 5;
        let r_list = complete(src, r_cursor, &spans, CompletionContext::default()).unwrap();
        assert!(r_list.items.iter().any(|i| i.label == "setHeader"));

        let resp_cursor = src.len();
        let resp_list = complete(src, resp_cursor, &spans, CompletionContext::default()).unwrap();
        assert!(resp_list.items.iter().any(|i| i.label == "json"));
    }

    #[test]
    fn hook_bodies_complete_their_own_parameters_but_no_top_level_items() {
        let params = ["response".to_owned(), "r".to_owned()];
        let labels = |source: &str, slot: HookSlot| -> Vec<String> {
            let ctx = CompletionContext {
                hook: Some(HookScope {
                    slot,
                    params: &params,
                }),
                ..CompletionContext::default()
            };
            complete(source, source.len(), &js_spans(source), ctx)
                .map(|list| list.items.into_iter().map(|item| item.label).collect())
                .unwrap_or_default()
        };
        let has = |labels: Vec<String>, label: &str| labels.iter().any(|item| item == label);
        assert!(has(labels("response.", HookSlot::After), "json"));
        assert!(has(labels("r.", HookSlot::After), "method"));
        assert!(has(labels("response.", HookSlot::Before), "setHeader"));
        assert!(labels("other.", HookSlot::After).is_empty());
        assert!(has(labels("ex", HookSlot::After), "expect"));
        for top_level in ["before", "after", "onErr", "reque"] {
            for label in labels(top_level, HookSlot::After) {
                assert!(
                    !["beforeEach", "afterEach", "onError", "request"].contains(&label.as_str()),
                    "{label}"
                );
            }
        }
        assert!(labels("// @t", HookSlot::Before).is_empty());
        // `bearer` requires `req`, so renamed params (`response`, `r`) omit it while default
        // `req` offers it only in `Before`.
        assert!(!has(labels("bearer", HookSlot::Before), "bearer"));
        let default_params = vec!["req".to_owned(), "ctx".to_owned()];
        let default_labels = |source: &str, slot: HookSlot| -> Vec<String> {
            let ctx = CompletionContext {
                hook: Some(HookScope {
                    slot,
                    params: &default_params,
                }),
                ..CompletionContext::default()
            };
            complete(source, source.len(), &js_spans(source), ctx)
                .map(|list| list.items.into_iter().map(|item| item.label).collect())
                .unwrap_or_default()
        };
        assert!(has(default_labels("bearer", HookSlot::Before), "bearer"));
        assert!(!has(default_labels("bearer", HookSlot::After), "bearer"));
    }

    #[test]
    fn string_context_completions_cover_requests_vars_headers_and_types() {
        let paired = vec!["login".to_owned(), "listUsers".to_owned()];
        let known: BTreeSet<String> = ["api_token".to_owned(), "base_url".to_owned()]
            .into_iter()
            .collect();
        let ctx = CompletionContext {
            paired_request_ids: &paired,
            known_vars: Some(&known),
            hook: None,
        };

        // request("<prefix> ranks unhooked IDs above already-hooked IDs.
        let src_req = "request(\"login\", {});\nrequest(\"";
        let spans_req = js_spans(src_req);
        let req_list = complete(src_req, src_req.len(), &spans_req, ctx).unwrap();
        assert_eq!(req_list.items[0].label, "listUsers");
        assert_eq!(req_list.items[1].label, "login");
        assert_eq!(req_list.items[1].detail, "already hooked");

        // vars.get("<prefix> suggests variable names only (never values).
        let src_var = "vars.get(\"api";
        let spans_var = js_spans(src_var);
        let var_list = complete(src_var, src_var.len(), &spans_var, ctx).unwrap();
        assert_eq!(var_list.items.len(), 1);
        assert_eq!(var_list.items[0].label, "api_token");
        assert_eq!(var_list.items[0].kind, CompletionKind::Variable);

        // req.setHeader("<prefix> suggests standard HTTP headers.
        let src_hdr = "req.setHeader(\"Auth";
        let spans_hdr = js_spans(src_hdr);
        let hdr_list = complete(src_hdr, src_hdr.len(), &spans_hdr, ctx).unwrap();
        assert_eq!(hdr_list.items[0].label, "Authorization");

        // expect(x).toBeType("<prefix> suggests JS type names.
        let src_ty = "expect(x).toBeType(\"str";
        let spans_ty = js_spans(src_ty);
        let ty_list = complete(src_ty, src_ty.len(), &spans_ty, ctx).unwrap();
        assert_eq!(ty_list.items[0].label, "string");
    }

    #[test]
    fn comment_directives_and_global_completions_work() {
        let src_dir = "// @ti";
        let spans_dir = js_spans(src_dir);
        assert!(should_auto_trigger(src_dir, src_dir.len(), &spans_dir));
        let dir_list = complete(
            src_dir,
            src_dir.len(),
            &spans_dir,
            CompletionContext::default(),
        )
        .unwrap();
        assert_eq!(dir_list.replace_range, 3..6);
        assert_eq!(dir_list.items[0].label, "@timeout");

        let src_glob = "bef";
        let spans_glob = js_spans(src_glob);
        assert!(should_auto_trigger(src_glob, src_glob.len(), &spans_glob));
        let glob_list = complete(
            src_glob,
            src_glob.len(),
            &spans_glob,
            CompletionContext::default(),
        )
        .unwrap();
        assert_eq!(glob_list.items[0].label, "beforeEach");

        // `test` signature contains `() =>` inside callback, so caret must land inside `test(|)`.
        let src_test = "tes";
        let spans_test = js_spans(src_test);
        let test_list = complete(
            src_test,
            src_test.len(),
            &spans_test,
            CompletionContext::default(),
        )
        .unwrap();
        let test_fn = test_list
            .items
            .iter()
            .find(|i| i.label == "test" && i.kind == CompletionKind::Function)
            .unwrap();
        assert_eq!(test_fn.insert_text, "test()");
        assert_eq!(test_fn.cursor_byte_offset, 5);

        // Directives are only suggested in leading comments.
        let src_non_leading = "const x = 1;\n// @ti";
        let spans_nl = js_spans(src_non_leading);
        assert!(
            complete(
                src_non_leading,
                src_non_leading.len(),
                &spans_nl,
                CompletionContext::default(),
            )
            .is_none()
        );

        // Unrelated `obj.before(...)` does not alias `x` as `req`, while default param with parens works.
        let src_obj = "obj.before((x) => { x. });";
        let spans_obj = js_spans(src_obj);
        let x_cursor = src_obj.find("x.").unwrap() + 2;
        assert!(complete(src_obj, x_cursor, &spans_obj, CompletionContext::default()).is_none());

        let src_def = "beforeEach((r = fallback(), c) => { c. });";
        let spans_def = js_spans(src_def);
        let c_cursor = src_def.find("c.").unwrap() + 2;
        let c_list = complete(src_def, c_cursor, &spans_def, CompletionContext::default()).unwrap();
        assert!(c_list.items.iter().any(|i| i.label == "env"));
    }

    #[test]
    fn hook_scope_respects_positional_params_auto_trigger_and_snippet_requirements() {
        // Destructured first param leaves `""` at index 0, so `r` maps to `Req` and `c` to `Ctx`.
        let params = vec![String::new(), "r".to_owned(), "c".to_owned()];
        let scope = HookScope {
            slot: HookSlot::After,
            params: &params,
        };
        let ctx = CompletionContext {
            paired_request_ids: &["login".to_owned()],
            known_vars: None,
            hook: Some(scope),
        };
        let src_r = "r.";
        let spans_r = js_spans(src_r);
        let list_r = complete(src_r, src_r.len(), &spans_r, ctx).unwrap();
        assert!(list_r.items.iter().any(|i| i.label == "url"));
        assert!(!list_r.items.iter().any(|i| i.label == "status"));

        let src_c = "c.";
        let spans_c = js_spans(src_c);
        let list_c = complete(src_c, src_c.len(), &spans_c, ctx).unwrap();
        assert!(list_c.items.iter().any(|i| i.label == "env"));

        // Auto-trigger works inside string calls on renamed params and skips directives in hooks.
        let src_hdr = "r.header(\"Auth";
        let spans_hdr = js_spans(src_hdr);
        assert!(should_auto_trigger_in_scope(
            src_hdr,
            src_hdr.len(),
            &spans_hdr,
            Some(scope),
        ));
        let src_dir = "// @ti";
        let spans_dir = js_spans(src_dir);
        assert!(!should_auto_trigger_in_scope(
            src_dir,
            src_dir.len(),
            &spans_dir,
            Some(scope),
        ));

        // `request("` does not offer request-id completion inside a hook tab.
        let src_req = "request(\"lo";
        let spans_req = js_spans(src_req);
        assert!(complete(src_req, src_req.len(), &spans_req, ctx).is_none());

        // Swapped parameter name `before(res, ctx)` resolves `res.` to `Req`, not `Res`.
        let swapped = vec!["res".to_owned(), "ctx".to_owned()];
        let before_scope = HookScope {
            slot: HookSlot::Before,
            params: &swapped,
        };
        let before_ctx = CompletionContext {
            hook: Some(before_scope),
            ..CompletionContext::default()
        };
        let src_swapped = "res.";
        let spans_swapped = js_spans(src_swapped);
        let list_swapped =
            complete(src_swapped, src_swapped.len(), &spans_swapped, before_ctx).unwrap();
        assert!(list_swapped.items.iter().any(|i| i.label == "setHeader"));
        assert!(!list_swapped.items.iter().any(|i| i.label == "elapsedMs"));

        // Snippets whose required parameter isn't in `params` are omitted from hook autocomplete.
        let src_snip = "testStatus";
        let spans_snip = js_spans(src_snip);
        let no_res = complete(src_snip, src_snip.len(), &spans_snip, ctx);
        assert!(
            no_res
                .as_ref()
                .is_none_or(|l| !l.items.iter().any(|i| i.label == "testStatus"))
        );
    }
}
