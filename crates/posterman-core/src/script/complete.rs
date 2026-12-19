//! Context-aware, pure JavaScript completion engine for `<file>.http.js` sidecars.
//!
//! Operates on UTF-8 byte offsets and pre-lexed [`Span`] slices from `highlight::js_spans`
//! so the editor can invoke it without char↔byte conversions or re-lexing.

use crate::{
    highlight::{Span, TokenKind},
    script::catalog::{self, ApiDoc, ApiReceiver, expand_snippet, registered_request_ids},
};
use fuzzy_matcher::{FuzzyMatcher, skim::SkimMatcherV2};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

/// External workspace context supplied to [`complete`].
#[derive(Clone, Copy, Debug, Default)]
pub struct CompletionContext<'a> {
    /// `# @name` request IDs from the paired `.http` file (in file order).
    pub paired_request_ids: &'a [String],
    /// Known variable names (file `@var`, env, script overlay, process) — names only, never values.
    pub known_vars: Option<&'a BTreeSet<String>>,
}

/// Visual/semantic category of a completion suggestion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionKind {
    Function,
    Property,
    Snippet,
    RequestId,
    Variable,
    Header,
    Matcher,
    Directive,
    Keyword,
}

impl CompletionKind {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Function => "fn",
            Self::Property => "prop",
            Self::Snippet => "snip",
            Self::RequestId => "id",
            Self::Variable => "var",
            Self::Header => "hdr",
            Self::Matcher => "chk",
            Self::Directive => "dir",
            Self::Keyword => "kw",
        }
    }
}

/// A single ranked completion candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub kind: CompletionKind,
    pub detail: String,
    pub doc: String,
    pub insert_text: String,
    /// UTF-8 byte offset relative to `insert_text` start where the caret should land.
    pub cursor_byte_offset: usize,
}

/// Ranked completion results anchored to a byte replacement range in `source`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionList {
    pub replace_range: Range<usize>,
    pub items: Vec<CompletionItem>,
}

const COMMON_HTTP_HEADERS: &[&str] = &[
    "Accept",
    "Accept-Encoding",
    "Accept-Language",
    "Authorization",
    "Cache-Control",
    "Content-Type",
    "Cookie",
    "If-Modified-Since",
    "If-None-Match",
    "Origin",
    "Referer",
    "User-Agent",
    "X-Api-Key",
    "X-Correlation-Id",
    "X-Forwarded-For",
    "X-Request-Id",
];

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
    let cursor = clamp_byte(source, cursor_byte);
    if cursor == 0 {
        return false;
    }

    if let Some(span) = span_covering_or_ending(spans, cursor) {
        match span.kind {
            TokenKind::Comment => {
                return comment_directive_range(source, cursor, span).is_some();
            }
            TokenKind::String => {
                return string_call_context(source, cursor, spans, span).is_some();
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
    let cursor = clamp_byte(source, cursor_byte);

    // 1. Comment directive (`// @...`) or string literal context.
    if let Some(span) = span_covering_or_ending(spans, cursor) {
        if span.kind == TokenKind::Comment {
            let range = comment_directive_range(source, cursor, span)?;
            let prefix = &source[range.clone()];
            return complete_directives(prefix, range);
        }
        if span.kind == TokenKind::String && cursor > span.range.start {
            // Check whether cursor is strictly inside the string (not after its closing quote).
            let inside_string =
                cursor < span.range.end || !is_closed_string(&source[span.range.clone()]);
            if inside_string {
                let call_ctx = string_call_context(source, cursor, spans, span)?;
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
        let (receiver, is_negated_expect) = resolve_member_receiver(source, ident_start, spans)?;
        return complete_members(receiver, is_negated_expect, prefix, replace_range);
    }

    // 3. Global / statement position.
    let indent = current_line_indent(source, ident_start);
    complete_globals_and_snippets(prefix, replace_range, indent)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StringCallKind {
    RequestId,
    VarName,
    HeaderName,
    ExpectType,
}

fn clamp_byte(source: &str, byte: usize) -> usize {
    let mut b = byte.min(source.len());
    while b > 0 && !source.is_char_boundary(b) {
        b -= 1;
    }
    b
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn ident_start_before(source: &str, cursor: usize) -> usize {
    let bytes = source.as_bytes();
    let mut i = cursor;
    while i > 0 && is_ident_byte(bytes[i - 1]) {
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
        let cursor_byte_offset = char_index_to_byte(&expanded.text, expanded.cursor_char_offset);
        scored.push((
            score,
            CompletionItem {
                label,
                kind: CompletionKind::Directive,
                detail: doc.range.to_owned(),
                doc: doc.summary.to_owned(),
                insert_text: expanded.text,
                cursor_byte_offset,
            },
        ));
    }
    finish_list(replace_range, scored)
}

/// Skip whitespace and comments backward from `pos` and return the index immediately after the
/// last non-trivia byte.
fn skip_trivia_backward(source: &str, mut pos: usize, spans: &[Span]) -> usize {
    let bytes = source.as_bytes();
    loop {
        while pos > 0 && bytes[pos - 1].is_ascii_whitespace() {
            pos -= 1;
        }
        if pos == 0 {
            return 0;
        }
        let idx = spans.partition_point(|s| s.range.end < pos);
        if let Some(span) = spans.get(idx)
            && span.kind == TokenKind::Comment
            && span.range.start < pos
            && pos <= span.range.end
        {
            pos = span.range.start;
            continue;
        }
        return pos;
    }
}

/// If `pos` sits right after `)`, walk backward to the matching `(` (skipping strings/comments)
/// and return the byte offset of `(`.
fn match_paren_backward(source: &str, close_paren_end: usize, spans: &[Span]) -> Option<usize> {
    let bytes = source.as_bytes();
    if close_paren_end == 0 || bytes[close_paren_end - 1] != b')' {
        return None;
    }
    let mut depth = 1usize;
    let mut i = close_paren_end - 1;
    let mut span_idx = spans.partition_point(|s| s.range.start < i);
    while i > 0 {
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
    cursor: usize,
    spans: &[Span],
    string_span: &Span,
) -> Option<StringCallKind> {
    let _ = cursor;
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
        let (receiver, _) = resolve_member_receiver(source, call_start, spans)?;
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

    if callee == "request" {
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
                            doc: "Known variable name from file, environment, script overlay, or process."
                                .to_owned(),
                            cursor_byte_offset: name.len(),
                            insert_text: name.clone(),
                        },
                    ));
                }
            }
        }
        StringCallKind::HeaderName => {
            for &header in COMMON_HTTP_HEADERS {
                let Some(score) = match_score(&matcher, header, prefix) else {
                    continue;
                };
                scored.push((
                    score,
                    CompletionItem {
                        label: header.to_owned(),
                        kind: CompletionKind::Header,
                        detail: "HTTP header".to_owned(),
                        doc: format!("Standard HTTP header `{header}`."),
                        cursor_byte_offset: header.len(),
                        insert_text: header.to_owned(),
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
fn resolve_member_receiver(
    source: &str,
    ident_start: usize,
    spans: &[Span],
) -> Option<(ApiReceiver, bool)> {
    let before_ident = skip_trivia_backward(source, ident_start, spans);
    if before_ident == 0 || source.as_bytes()[before_ident - 1] != b'.' {
        return None;
    }
    let recv_end = skip_trivia_backward(source, before_ident - 1, spans);
    if recv_end == 0 {
        return None;
    }

    // Chained `expect(...).`
    if source.as_bytes()[recv_end - 1] == b')' {
        if is_expect_call_ending_at(source, recv_end, spans) {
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
        let before_not = skip_trivia_backward(source, recv_start, spans);
        if before_not > 0 && source.as_bytes()[before_not - 1] == b'.' {
            let before_dot = skip_trivia_backward(source, before_not - 1, spans);
            if is_expect_call_ending_at(source, before_dot, spans) {
                return Some((ApiReceiver::Expect, true));
            }
        }
    }

    // Ensure the receiver isn't itself a property of another object (e.g. `foo.req.`).
    let before_recv = skip_trivia_backward(source, recv_start, spans);
    if before_recv > 0 && source.as_bytes()[before_recv - 1] == b'.' {
        return None;
    }

    if let Some(receiver) = ApiReceiver::from_ident(recv_ident) {
        return Some((receiver, false));
    }

    // Check enclosing hook parameter aliases (e.g. `beforeEach((r, c) => { r. })`).
    let aliases = enclosing_hook_param_aliases(source, ident_start, spans);
    aliases.get(recv_ident).copied().map(|r| (r, false))
}

fn is_expect_call_ending_at(source: &str, close_paren_end: usize, spans: &[Span]) -> bool {
    let Some(open_paren) = match_paren_backward(source, close_paren_end, spans) else {
        return false;
    };
    let callee_end = skip_trivia_backward(source, open_paren, spans);
    let callee_start = ident_start_before(source, callee_end);
    &source[callee_start..callee_end] == "expect"
}

/// Scan enclosing hook callbacks (`beforeEach`, `afterEach`, `onError`, and `before`/`after`/
/// `onError` methods inside `request(...)`) to map renamed callback parameters to their
/// Posterman [`ApiReceiver`] types.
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
        if let Some(span) = span_at_byte(spans, i)
            && matches!(span.kind, TokenKind::String | TokenKind::Comment)
        {
            i = span.range.end;
            continue;
        }
        if !is_ident_byte(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < limit && is_ident_byte(bytes[i]) {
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

fn span_at_byte(spans: &[Span], byte: usize) -> Option<&Span> {
    let idx = spans.partition_point(|s| s.range.end <= byte);
    let span = spans.get(idx)?;
    (span.range.start <= byte && byte < span.range.end).then_some(span)
}

fn skip_trivia_forward(source: &str, mut pos: usize, limit: usize, spans: &[Span]) -> usize {
    let bytes = source.as_bytes();
    while pos < limit {
        if bytes[pos].is_ascii_whitespace() {
            pos += 1;
            continue;
        }
        if let Some(span) = span_at_byte(spans, pos)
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
            .is_some_and(|&b| is_ident_byte(b))
    {
        pos = skip_trivia_forward(source, pos + "function".len(), limit, spans);
    }

    // Parse parameter list: either `(a, b)` or single unparenthesized arrow param `r =>`.
    let params = if pos < limit && bytes[pos] == b'(' {
        let close = find_matching_close_paren(source, pos, limit, spans)?;
        let list = parse_param_names(&source[pos + 1..close]);
        pos = skip_trivia_forward(source, close + 1, limit, spans);
        list
    } else if pos < limit && is_ident_byte(bytes[pos]) {
        let start = pos;
        while pos < limit && is_ident_byte(bytes[pos]) {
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
        if let Some(span) = span_at_byte(spans, i)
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
            let end = trimmed.bytes().take_while(|&b| is_ident_byte(b)).count();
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
            if let Some(span) = span_at_byte(spans, i)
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
            if let Some(span) = span_at_byte(spans, i)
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
) -> Option<CompletionList> {
    let matcher = SkimMatcherV2::default();
    let mut scored = Vec::new();

    for doc in catalog::all_api_docs() {
        if doc.receiver != ApiReceiver::Global {
            continue;
        }
        let Some(score) = match_score(&matcher, doc.name, prefix) else {
            continue;
        };
        scored.push((score + 200, api_doc_to_item(doc)));
    }

    for snippet in catalog::all_snippets() {
        let trigger_score = match_score(&matcher, snippet.trigger, prefix);
        let label_score = match_score(&matcher, snippet.label, prefix);
        let Some(score) = trigger_score.into_iter().chain(label_score).max() else {
            continue;
        };
        let expanded = expand_snippet(snippet.body, indent, "\n");
        let cursor_byte_offset = char_index_to_byte(&expanded.text, expanded.cursor_char_offset);
        scored.push((
            score + 100,
            CompletionItem {
                label: snippet.trigger.to_owned(),
                kind: CompletionKind::Snippet,
                detail: snippet.label.to_owned(),
                doc: snippet.description.to_owned(),
                insert_text: expanded.text,
                cursor_byte_offset,
            },
        ));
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
    }
}

fn char_index_to_byte(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(text.len())
}

fn match_score(matcher: &SkimMatcherV2, candidate: &str, prefix: &str) -> Option<i64> {
    if prefix.is_empty() {
        return Some(0);
    }
    let score = matcher.fuzzy_match(candidate, prefix)?;
    let lower_cand = candidate.to_ascii_lowercase();
    let lower_pref = prefix.to_ascii_lowercase();
    let bonus = if lower_cand == lower_pref {
        1_000
    } else if lower_cand.starts_with(&lower_pref) {
        500
    } else {
        0
    };
    Some(score + bonus)
}

fn finish_list(
    replace_range: Range<usize>,
    mut scored: Vec<(i64, CompletionItem)>,
) -> Option<CompletionList> {
    if scored.is_empty() {
        return None;
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.label.cmp(&b.1.label)));
    let items = scored.into_iter().map(|(_, item)| item).collect();
    Some(CompletionList {
        replace_range,
        items,
    })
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
    fn string_context_completions_cover_requests_vars_headers_and_types() {
        let paired = vec!["login".to_owned(), "listUsers".to_owned()];
        let known: BTreeSet<String> = ["api_token".to_owned(), "base_url".to_owned()]
            .into_iter()
            .collect();
        let ctx = CompletionContext {
            paired_request_ids: &paired,
            known_vars: Some(&known),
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
}
