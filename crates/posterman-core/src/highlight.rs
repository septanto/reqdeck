use std::{
    collections::BTreeSet,
    ops::Range,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug)]
pub struct ResponseHighlightContext<'a> {
    pub current_file: &'a Path,
    pub cached_responses: &'a BTreeSet<(PathBuf, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Plain,
    Comment,
    Separator,
    Method,
    Url,
    Header,
    Variable,
    MissingVariable,
    String,
    Number,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub range: Range<usize>,
    pub kind: TokenKind,
}

fn push_span(spans: &mut Vec<Span>, start: usize, end: usize, kind: TokenKind) {
    if start < end {
        if let Some(last) = spans.last_mut()
            && last.kind == kind
            && last.range.end == start
        {
            last.range.end = end;
            return;
        }
        spans.push(Span {
            range: start..end,
            kind,
        });
    }
}

fn push_placeholder(
    spans: &mut Vec<Span>,
    offset: usize,
    text: &str,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) -> usize {
    debug_assert!(text.starts_with("{{"));
    let line_end = text.find('\n').unwrap_or(text.len());
    let after = &text[2..line_end];
    let Some(close) = after.find("}}") else {
        // Unclosed placeholders are marked missing through the end of this line.
        push_span(spans, offset, offset + line_end, TokenKind::MissingVariable);
        return line_end;
    };
    let length = 2 + close + 2;
    let kind = placeholder_kind(known, responses, after[..close].trim());
    push_span(spans, offset, offset + length, kind);
    length
}

fn push_variables(
    spans: &mut Vec<Span>,
    mut offset: usize,
    mut text: &str,
    base_kind: TokenKind,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) {
    while let Some(start) = text.find("{{") {
        push_span(spans, offset, offset + start, base_kind);
        let consumed = push_placeholder(spans, offset + start, &text[start..], known, responses);
        offset += start + consumed;
        text = &text[start + consumed..];
    }
    push_span(spans, offset, offset + text.len(), base_kind);
}

fn placeholder_kind(
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
    name: &str,
) -> TokenKind {
    match crate::response_ref::ResponseRef::parse(name) {
        Ok(Some(reference)) => match responses {
            Some(ctx) => {
                let key = (
                    reference.target_file(ctx.current_file).to_path_buf(),
                    reference.request_id,
                );
                if ctx.cached_responses.contains(&key) {
                    TokenKind::Variable
                } else {
                    TokenKind::MissingVariable
                }
            }
            None => TokenKind::Variable,
        },
        Err(_) => TokenKind::MissingVariable,
        Ok(None) => {
            let unresolved = !crate::env::is_valid_name(name)
                || known.is_some_and(|known| !known.contains(name));
            if unresolved {
                TokenKind::MissingVariable
            } else {
                TokenKind::Variable
            }
        }
    }
}

fn push_assignment(
    spans: &mut Vec<Span>,
    offset: usize,
    line: &str,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) {
    if let Some(equals) = line.find('=') {
        push_span(spans, offset, offset + equals + 1, TokenKind::Header);
        push_variables(
            spans,
            offset + equals + 1,
            &line[equals + 1..],
            TokenKind::String,
            known,
            responses,
        );
    } else {
        push_span(spans, offset, offset + line.len(), TokenKind::Plain);
    }
}

fn push_name_directive(spans: &mut Vec<Span>, offset: usize, line: &str) -> bool {
    let Some(parsed) = crate::parser::parse_name_directive(line) else {
        return false;
    };
    let line_without_nl = line.trim_end_matches(['\r', '\n']);
    let Some(tag_start) = line_without_nl.find("@name") else {
        return false;
    };
    let tag_end = tag_start + "@name".len();
    let rest = &line_without_nl[tag_end..];
    let trimmed_rest = rest.trim_start();
    let ws_len = rest.len() - trimmed_rest.len();
    let val_start = tag_end + ws_len;
    let val_trimmed = trimmed_rest.trim_end();
    let val_end = val_start + val_trimmed.len();

    push_span(spans, offset, offset + tag_start, TokenKind::Comment);
    let tag_kind = if val_start < val_end {
        TokenKind::Header
    } else {
        // Empty `# @name` directive: mark `@name` itself as an error span.
        TokenKind::MissingVariable
    };
    push_span(spans, offset + tag_start, offset + tag_end, tag_kind);
    push_span(
        spans,
        offset + tag_end,
        offset + val_start,
        TokenKind::Plain,
    );
    if val_start < val_end {
        let kind = if parsed.is_ok() {
            TokenKind::Variable
        } else {
            TokenKind::MissingVariable
        };
        push_span(spans, offset + val_start, offset + val_end, kind);
    }
    push_span(
        spans,
        offset + val_end,
        offset + line.len(),
        TokenKind::Plain,
    );
    true
}

/// Emit a leading `Plain` span for a UTF-8 BOM (if present) and return `(bom_len, rest)`.
fn split_leading_bom<'a>(spans: &mut Vec<Span>, text: &'a str) -> (usize, &'a str) {
    if let Some(rest) = text.strip_prefix('\u{feff}') {
        let bom_len = '\u{feff}'.len_utf8();
        push_span(spans, 0, bom_len, TokenKind::Plain);
        (bom_len, rest)
    } else {
        (0, text)
    }
}

/// Find the byte length of the leading token on a request line, skipping whitespace
/// inside `{{ ... }}` placeholders on the same line.
fn request_first_token_len(trimmed: &str) -> usize {
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' && bytes.get(i + 1) == Some(&b'{') {
            let line_end = trimmed[i..].find('\n').map_or(trimmed.len(), |n| i + n);
            if let Some(close) = trimmed[i + 2..line_end].find("}}") {
                i = i + 2 + close + 2;
                continue;
            }
            return line_end;
        }
        let ch = trimmed[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            return i;
        }
        i += ch.len_utf8();
    }
    trimmed.len()
}

pub fn is_json_content_type(value: &str) -> Option<bool> {
    let media_type = value.split(';').next().unwrap_or(value).trim();
    if media_type.is_empty() || media_type.contains("{{") {
        None
    } else if media_type.eq_ignore_ascii_case("application/json")
        || (media_type.contains('/')
            && media_type.len() > 5
            && media_type.as_bytes()[media_type.len() - 5..].eq_ignore_ascii_case(b"+json"))
    {
        Some(true)
    } else {
        Some(false)
    }
}

/// Inspect parsed request headers to determine whether the body should be highlighted as JSON.
/// Follows the same last-header-wins rule as `http_spans_with_responses`.
pub fn headers_json_content_type(headers: &[(String, String)]) -> Option<bool> {
    let mut result = None;
    for (name, value) in headers {
        if name.trim().eq_ignore_ascii_case("content-type") {
            result = is_json_content_type(value);
        }
    }
    result
}

/// Highlight a standalone request body (JSON when indicated by `Content-Type` or sniffed from
/// the first non-empty line, otherwise plain text), including `{{variable}}` and response-ref
/// placeholders.
pub fn body_spans_with_responses(
    text: &str,
    mut is_json: Option<bool>,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) -> Vec<Span> {
    let mut spans = Vec::new();
    let (offset, body) = split_leading_bom(&mut spans, text);
    if is_json.is_none() {
        for line in body.split_inclusive('\n') {
            let trimmed = line.trim_start();
            if !trimmed.is_empty() {
                is_json = Some(!trimmed.starts_with("{{") && trimmed.starts_with(['{', '[']));
                break;
            }
        }
    }
    if is_json == Some(true) {
        push_json(&mut spans, offset, body, known, responses, true);
    } else {
        push_variables(&mut spans, offset, body, TokenKind::Plain, known, responses);
    }
    spans
}

/// Highlight `{{variable}}` and response-reference placeholders within a single value slice
/// (such as a URL or HTTP header value) using `base_kind` for non-placeholder text.
pub fn variable_spans_with_responses(
    text: &str,
    base_kind: TokenKind,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) -> Vec<Span> {
    let mut spans = Vec::new();
    push_variables(&mut spans, 0, text, base_kind, known, responses);
    spans
}

pub fn http_spans(text: &str, known: Option<&BTreeSet<String>>) -> Vec<Span> {
    http_spans_with_responses(text, known, None)
}

pub fn http_spans_with_responses(
    text: &str,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) -> Vec<Span> {
    enum State {
        Preamble,
        Headers { json_content_type: Option<bool> },
        Body { start: usize, is_json: Option<bool> },
    }
    let mut spans = Vec::new();
    let mut state = State::Preamble;
    let (mut offset, content) = split_leading_bom(&mut spans, text);

    let flush_body = |spans: &mut Vec<Span>, start: usize, end: usize, is_json: Option<bool>| {
        if start >= end {
            return;
        }
        let slice = &text[start..end];
        if is_json == Some(true) {
            push_json(spans, start, slice, known, responses, true);
        } else {
            push_variables(spans, start, slice, TokenKind::Plain, known, responses);
        }
    };

    for line in content.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("###") {
            if let State::Body { start, is_json } = state {
                flush_body(&mut spans, start, offset, is_json);
            }
            state = State::Preamble;
            push_span(
                &mut spans,
                offset,
                offset + line.len(),
                TokenKind::Separator,
            );
        } else if !matches!(state, State::Body { .. })
            && (trimmed.starts_with('#') || trimmed.starts_with("//"))
        {
            if matches!(state, State::Preamble) && push_name_directive(&mut spans, offset, line) {
                // Highlighted as `# @name <id>` directive.
            } else {
                push_span(&mut spans, offset, offset + line.len(), TokenKind::Comment);
            }
        } else {
            match &mut state {
                State::Preamble if trimmed.starts_with('@') => {
                    push_assignment(&mut spans, offset, line, known, responses)
                }
                State::Preamble if !trimmed.is_empty() => {
                    let leading = line.len() - trimmed.len();
                    let end = leading + request_first_token_len(trimmed);
                    let first_token = &line[leading..end];
                    let is_bare_url =
                        first_token.starts_with("http://") || first_token.starts_with("https://");
                    push_span(&mut spans, offset, offset + leading, TokenKind::Plain);
                    if is_bare_url {
                        push_variables(
                            &mut spans,
                            offset + leading,
                            first_token,
                            TokenKind::Url,
                            known,
                            responses,
                        );
                        push_variables(
                            &mut spans,
                            offset + end,
                            &line[end..],
                            TokenKind::Plain,
                            known,
                            responses,
                        );
                    } else {
                        push_variables(
                            &mut spans,
                            offset + leading,
                            first_token,
                            TokenKind::Method,
                            known,
                            responses,
                        );
                        push_variables(
                            &mut spans,
                            offset + end,
                            &line[end..],
                            TokenKind::Url,
                            known,
                            responses,
                        );
                    }
                    state = State::Headers {
                        json_content_type: None,
                    };
                }
                State::Headers { json_content_type } if trimmed.is_empty() => {
                    let is_json = *json_content_type;
                    push_span(&mut spans, offset, offset + line.len(), TokenKind::Plain);
                    state = State::Body {
                        start: offset + line.len(),
                        is_json,
                    };
                }
                State::Headers { .. } if trimmed.starts_with(['?', '&']) => {
                    push_variables(&mut spans, offset, line, TokenKind::Url, known, responses);
                }
                State::Headers { json_content_type } => {
                    if let Some(colon) = line.find(':') {
                        if line[..colon].trim().eq_ignore_ascii_case("content-type") {
                            *json_content_type = is_json_content_type(&line[colon + 1..]);
                        }
                        push_variables(
                            &mut spans,
                            offset,
                            &line[..colon + 1],
                            TokenKind::Header,
                            known,
                            responses,
                        );
                        push_variables(
                            &mut spans,
                            offset + colon + 1,
                            &line[colon + 1..],
                            TokenKind::Plain,
                            known,
                            responses,
                        );
                    } else {
                        push_variables(
                            &mut spans,
                            offset,
                            line,
                            TokenKind::Plain,
                            known,
                            responses,
                        );
                    }
                }
                State::Body { is_json, .. } => {
                    if is_json.is_none() && !trimmed.is_empty() {
                        *is_json =
                            Some(!trimmed.starts_with("{{") && trimmed.starts_with(['{', '[']));
                    }
                }
                State::Preamble => {
                    push_variables(&mut spans, offset, line, TokenKind::Plain, known, responses)
                }
            }
        }
        offset += line.len();
    }
    if let State::Body { start, is_json } = state {
        flush_body(&mut spans, start, offset, is_json);
    }
    spans
}

pub fn plain_spans(text: &str) -> Vec<Span> {
    if text.is_empty() {
        Vec::new()
    } else {
        vec![Span {
            range: 0..text.len(),
            kind: TokenKind::Plain,
        }]
    }
}

pub fn env_spans(text: &str, known: Option<&BTreeSet<String>>) -> Vec<Span> {
    let mut spans = Vec::new();
    let (mut offset, content) = split_leading_bom(&mut spans, text);
    for line in content.split_inclusive('\n') {
        if line.trim_start().starts_with('#') || line.trim_start().starts_with("//") {
            push_span(&mut spans, offset, offset + line.len(), TokenKind::Comment);
        } else {
            push_assignment(&mut spans, offset, line, known, None);
        }
        offset += line.len();
    }
    spans
}

/// A small JSON lexer for request and response display; formatting/validity is
/// handled by serde_json. Byte ranges always follow UTF-8 boundaries, including escapes.
pub fn json_spans(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let (offset, content) = split_leading_bom(&mut spans, text);
    push_json(&mut spans, offset, content, None, None, false);
    spans
}

/// Lightweight UTF-8-safe JavaScript lexer for Raw-view highlighting of `.http.js` sidecars.
pub fn js_spans(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let (offset, content) = split_leading_bom(&mut spans, text);
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let b = bytes[i];
        // Line comment `// ...`
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            let start = i;
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            push_span(&mut spans, offset + start, offset + i, TokenKind::Comment);
            continue;
        }
        // Block comment `/* ... */`
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < len {
                i += 2;
            } else {
                i = len;
            }
            push_span(&mut spans, offset + start, offset + i, TokenKind::Comment);
            continue;
        }
        // Strings (`"..."`, `'...'`, `` `...` ``)
        if matches!(b, b'"' | b'\'' | b'`') {
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                let c = bytes[i];
                if c == b'\\' && i + 1 < len {
                    i += 1;
                    // Step over full UTF-8 char after escape.
                    let ch_len = content[i..].chars().next().map_or(1, char::len_utf8);
                    i += ch_len;
                    continue;
                }
                i += 1;
                if c == quote || (quote != b'`' && c == b'\n') {
                    break;
                }
            }
            push_span(&mut spans, offset + start, offset + i, TokenKind::String);
            continue;
        }
        // Numbers
        if b.is_ascii_digit() && (i == 0 || !is_js_ident_continue(bytes[i - 1])) {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'.')) {
                i += 1;
            }
            push_span(&mut spans, offset + start, offset + i, TokenKind::Number);
            continue;
        }
        // Identifiers & keywords
        if b.is_ascii_alphabetic() || matches!(b, b'_' | b'$') {
            let start = i;
            i += 1;
            while i < len && is_js_ident_continue(bytes[i]) {
                i += 1;
            }
            let word = &content[start..i];
            let kind = if is_js_keyword(word) {
                TokenKind::Method
            } else if is_js_posterman_global(word) {
                TokenKind::Variable
            } else {
                TokenKind::Plain
            };
            push_span(&mut spans, offset + start, offset + i, kind);
            continue;
        }
        // Any other UTF-8 character
        let ch_len = content[i..].chars().next().map_or(1, char::len_utf8);
        push_span(
            &mut spans,
            offset + i,
            offset + i + ch_len,
            TokenKind::Plain,
        );
        i += ch_len;
    }
    spans
}

fn is_js_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$')
}

fn is_js_keyword(word: &str) -> bool {
    matches!(
        word,
        "const"
            | "let"
            | "var"
            | "function"
            | "return"
            | "if"
            | "else"
            | "for"
            | "while"
            | "do"
            | "switch"
            | "case"
            | "default"
            | "break"
            | "continue"
            | "try"
            | "catch"
            | "finally"
            | "throw"
            | "new"
            | "typeof"
            | "instanceof"
            | "in"
            | "of"
            | "true"
            | "false"
            | "null"
            | "undefined"
            | "async"
            | "await"
            | "class"
            | "extends"
            | "this"
            | "void"
            | "delete"
    )
}

fn is_js_posterman_global(word: &str) -> bool {
    matches!(
        word,
        "posterman"
            | "vars"
            | "expect"
            | "test"
            | "fail"
            | "log"
            | "console"
            | "crypto"
            | "base64"
            | "url"
            | "now"
    )
}

fn is_plain_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-') || !b.is_ascii()
}

fn json_number_len(bytes: &[u8]) -> Option<usize> {
    let mut i = 0;
    if bytes.get(i) == Some(&b'-') {
        i += 1;
    }
    let digits_start = i;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    if i == digits_start {
        return None;
    }
    if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 2;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        let mut exp = i + 1;
        if matches!(bytes.get(exp), Some(b'+' | b'-')) {
            exp += 1;
        }
        let exp_digits = exp;
        while bytes.get(exp).is_some_and(u8::is_ascii_digit) {
            exp += 1;
        }
        if exp > exp_digits {
            i = exp;
        }
    }
    if bytes.get(i).is_some_and(|&b| is_plain_word_byte(b)) {
        return None;
    }
    Some(i)
}

fn json_keyword_len(bytes: &[u8]) -> Option<usize> {
    for keyword in [b"true".as_slice(), b"false".as_slice(), b"null".as_slice()] {
        if bytes.starts_with(keyword)
            && !bytes
                .get(keyword.len())
                .is_some_and(|&b| is_plain_word_byte(b))
        {
            return Some(keyword.len());
        }
    }
    None
}

fn push_json(
    spans: &mut Vec<Span>,
    offset: usize,
    text: &str,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
    allow_variables: bool,
) {
    let bytes = text.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        let b = bytes[pos];
        if allow_variables && b == b'{' && bytes.get(pos + 1) == Some(&b'{') {
            pos += push_placeholder(spans, offset + pos, &text[pos..], known, responses);
            continue;
        }
        if b == b'"' {
            let mut end = pos + 1;
            let mut escaped = false;
            let mut has_placeholder = false;
            let mut closed = false;
            while end < bytes.len() {
                let c = bytes[end];
                if c == b'\n' {
                    break;
                }
                end += 1;
                if allow_variables && c == b'{' && bytes.get(end) == Some(&b'{') {
                    has_placeholder = true;
                }
                if escaped {
                    escaped = false;
                } else if c == b'\\' {
                    escaped = true;
                } else if c == b'"' {
                    closed = true;
                    break;
                }
            }
            let kind = if closed
                && bytes[end..]
                    .iter()
                    .copied()
                    .find(|c| !c.is_ascii_whitespace())
                    == Some(b':')
            {
                TokenKind::Header
            } else {
                TokenKind::String
            };
            if has_placeholder {
                push_variables(spans, offset + pos, &text[pos..end], kind, known, responses);
            } else {
                push_span(spans, offset + pos, offset + end, kind);
            }
            pos = end;
            continue;
        }
        let at_boundary = pos == 0 || !is_plain_word_byte(bytes[pos - 1]);
        if at_boundary {
            if let Some(len) = json_number_len(&bytes[pos..]) {
                push_span(spans, offset + pos, offset + pos + len, TokenKind::Number);
                pos += len;
                continue;
            }
            if let Some(len) = json_keyword_len(&bytes[pos..]) {
                push_span(spans, offset + pos, offset + pos + len, TokenKind::Method);
                pos += len;
                continue;
            }
        }
        let mut end = pos + 1;
        while end < bytes.len() {
            let c = bytes[end];
            if c == b'"' || (allow_variables && c == b'{' && bytes.get(end + 1) == Some(&b'{')) {
                break;
            }
            if (c.is_ascii_digit() || matches!(c, b'-' | b't' | b'f' | b'n'))
                && !is_plain_word_byte(bytes[end - 1])
            {
                break;
            }
            end += 1;
        }
        push_span(spans, offset + pos, offset + end, TokenKind::Plain);
        pos = end;
    }
}

/// UTF-8-safe lexer for XML and HTML: tags, attribute names/values, comments,
/// CDATA sections, declarations, and character/entity references.
pub fn markup_spans(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let (offset, content) = split_leading_bom(&mut spans, text);
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        if content[i..].starts_with("<!--") {
            let end = content[i..].find("-->").map_or(len, |n| i + n + 3);
            push_span(&mut spans, offset + i, offset + end, TokenKind::Comment);
            i = end;
            continue;
        }
        if content[i..].starts_with("<![CDATA[") {
            let open_end = i + 9;
            let close = content[open_end..].find("]]>");
            let (body_end, end) = match close {
                Some(n) => (open_end + n, open_end + n + 3),
                None => (len, len),
            };
            push_span(
                &mut spans,
                offset + i,
                offset + open_end,
                TokenKind::Separator,
            );
            push_span(
                &mut spans,
                offset + open_end,
                offset + body_end,
                TokenKind::Plain,
            );
            push_span(
                &mut spans,
                offset + body_end,
                offset + end,
                TokenKind::Separator,
            );
            i = end;
            continue;
        }
        if content[i..].starts_with("<!") {
            // Doctype and other declarations, including an internal subset.
            let mut end = i + 2;
            let mut depth = 0usize;
            let mut quote: Option<u8> = None;
            while end < len {
                let byte = bytes[end];
                match quote {
                    Some(open) if byte == open => quote = None,
                    Some(_) => {}
                    None if byte == b'"' || byte == b'\'' => quote = Some(byte),
                    None if byte == b'[' => depth += 1,
                    None if byte == b']' => depth = depth.saturating_sub(1),
                    None if byte == b'>' && depth == 0 => {
                        end += 1;
                        break;
                    }
                    None => {}
                }
                end += 1;
            }
            push_span(&mut spans, offset + i, offset + end, TokenKind::Separator);
            i = end;
            continue;
        }
        if content[i..].starts_with("<?") {
            let end = content[i..].find("?>").map_or(len, |n| i + n + 2);
            push_span(&mut spans, offset + i, offset + end, TokenKind::Separator);
            i = end;
            continue;
        }
        if bytes[i] == b'<'
            && bytes
                .get(i + 1)
                .is_some_and(|&next| next == b'/' || next.is_ascii_alphabetic())
        {
            let end = markup_tag_end(content, i + 1);
            push_markup_tag(&mut spans, offset + i, &content[i..end]);
            i = end;
            continue;
        }
        // Text run: highlight `&entity;` / `&#123;` references, keep the rest plain.
        let next = content[i..].find('<').map_or(len, |n| i + n);
        if next == i {
            // A `<` that does not start a recognized construct.
            let ch_len = content[i..].chars().next().map_or(1, char::len_utf8);
            push_span(
                &mut spans,
                offset + i,
                offset + i + ch_len,
                TokenKind::Plain,
            );
            i += ch_len;
        } else {
            push_markup_text(&mut spans, offset + i, &content[i..next]);
            i = next;
        }
    }
    spans
}

fn markup_tag_end(content: &str, start: usize) -> usize {
    let bytes = content.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = start;
    while i < bytes.len() {
        let byte = bytes[i];
        match quote {
            Some(open) if byte == open => quote = None,
            Some(_) => {}
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None if byte == b'>' => return i + 1,
            None => {}
        }
        i += 1;
    }
    bytes.len()
}

fn push_markup_tag(spans: &mut Vec<Span>, offset: usize, raw: &str) {
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let open_len = if raw.starts_with("</") { 2 } else { 1 };
    push_span(spans, offset, offset + open_len, TokenKind::Plain);
    let mut i = open_len;
    let name_start = i;
    while i < len && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'>' | b'/') {
        i += 1;
    }
    if i > name_start {
        push_span(spans, offset + name_start, offset + i, TokenKind::Method);
    }
    while i < len {
        let byte = bytes[i];
        if byte.is_ascii_whitespace() {
            let start = i;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            push_span(spans, offset + start, offset + i, TokenKind::Plain);
        } else if matches!(byte, b'>' | b'/' | b'=') {
            push_span(spans, offset + i, offset + i + 1, TokenKind::Plain);
            i += 1;
        } else if byte == b'"' || byte == b'\'' {
            let start = i;
            i += 1;
            while i < len && bytes[i] != byte {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            push_span(spans, offset + start, offset + i, TokenKind::String);
        } else {
            let start = i;
            while i < len
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b'=' | b'>' | b'/')
            {
                i += 1;
            }
            push_span(spans, offset + start, offset + i, TokenKind::Header);
        }
    }
}

fn push_markup_text(spans: &mut Vec<Span>, offset: usize, text: &str) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut plain_start = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            let mut end = i + 1;
            if bytes.get(end) == Some(&b'#') {
                end += 1;
            }
            let digits_start = end;
            while end < bytes.len() && bytes[end].is_ascii_alphanumeric() {
                end += 1;
            }
            if end > digits_start && bytes.get(end) == Some(&b';') {
                push_span(spans, offset + plain_start, offset + i, TokenKind::Plain);
                push_span(spans, offset + i, offset + end + 1, TokenKind::Variable);
                plain_start = end + 1;
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    push_span(
        spans,
        offset + plain_start,
        offset + text.len(),
        TokenKind::Plain,
    );
}

fn is_yaml_number(word: &str) -> bool {
    let body = word.strip_prefix(['-', '+']).unwrap_or(word);
    if body.is_empty() {
        return false;
    }
    let bytes = body.as_bytes();
    let mut i = 0;
    let mut seen_int_digit = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        seen_int_digit = true;
        i += 1;
    }
    let mut seen_frac_digit = false;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            seen_frac_digit = true;
            i += 1;
        }
        if !seen_frac_digit {
            return false;
        }
    }
    if !seen_int_digit && !seen_frac_digit {
        return false;
    }
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
    }
    i == bytes.len()
}

fn is_yaml_keyword(word: &str) -> bool {
    matches!(
        word,
        "true" | "false" | "null" | "~" | "True" | "False" | "Null"
    )
}

fn is_yaml_key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'/') || !byte.is_ascii()
}

fn is_yaml_word_byte(byte: u8) -> bool {
    is_yaml_key_byte(byte) || matches!(byte, b'+' | b'~')
}

/// Lex a YAML scalar value (quoted strings, numbers, keywords, anchors, aliases,
/// and tags) starting at `start`, returning the end offset.
fn push_yaml_value(spans: &mut Vec<Span>, offset: usize, text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = start;
    while i < len {
        let byte = bytes[i];
        if byte == b'#' && (i == start || bytes[i - 1].is_ascii_whitespace()) {
            push_span(spans, offset + i, offset + len, TokenKind::Comment);
            return len;
        }
        if byte == b'"' || byte == b'\'' {
            let quote = byte;
            let open = i;
            i += 1;
            while i < len && bytes[i] != quote {
                if quote == b'"' && bytes[i] == b'\\' && i + 1 < len {
                    i += 1;
                }
                i += 1;
            }
            if i < len {
                i += 1;
            }
            push_span(spans, offset + open, offset + i, TokenKind::String);
            continue;
        }
        if matches!(byte, b'&' | b'*') {
            let open = i;
            i += 1;
            while i < len && is_yaml_key_byte(bytes[i]) {
                i += 1;
            }
            push_span(spans, offset + open, offset + i, TokenKind::Variable);
            continue;
        }
        if byte == b'!' {
            let open = i;
            i += 1;
            while i < len && (is_yaml_key_byte(bytes[i]) || bytes[i] == b'!') {
                i += 1;
            }
            push_span(spans, offset + open, offset + i, TokenKind::Separator);
            continue;
        }
        if is_yaml_word_byte(byte) {
            let open = i;
            let mut end = i;
            while end < len && is_yaml_word_byte(bytes[end]) {
                end += 1;
            }
            let word = &text[open..end];
            let kind = if is_yaml_number(word) {
                TokenKind::Number
            } else if is_yaml_keyword(word) {
                TokenKind::Method
            } else {
                TokenKind::Plain
            };
            push_span(spans, offset + open, offset + end, kind);
            i = end;
            continue;
        }
        let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
        push_span(spans, offset + i, offset + i + ch_len, TokenKind::Plain);
        i += ch_len;
    }
    i
}

/// Whether a YAML value is a block scalar header (`|`, `>`, with optional
/// chomping/indentation indicators), ignoring a trailing comment.
fn yaml_block_scalar_header(value: &str) -> bool {
    let value = value.split('#').next().unwrap_or("").trim();
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    matches!(first, '|' | '>') && chars.all(|ch| matches!(ch, '-' | '+' | '0'..='9'))
}

/// UTF-8-safe YAML lexer for response bodies: keys, quoted scalars, numbers,
/// keywords, comments, anchors/aliases, tags, document markers, and block scalars.
pub fn yaml_spans(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let (offset, content) = split_leading_bom(&mut spans, text);
    let mut block_indent: Option<usize> = None;
    let mut line_start = 0usize;
    for line in content.split_inclusive('\n') {
        let trimmed_start = line.len() - line.trim_start().len();
        let indent = line[..trimmed_start].chars().count();
        let body = &line[trimmed_start..];
        let line_offset = offset + line_start;
        if let Some(required) = block_indent {
            if body.trim().is_empty() || indent >= required {
                push_span(
                    &mut spans,
                    line_offset,
                    line_offset + line.len(),
                    TokenKind::String,
                );
                line_start += line.len();
                continue;
            }
            block_indent = None;
        }
        push_span(
            &mut spans,
            line_offset,
            line_offset + trimmed_start,
            TokenKind::Plain,
        );
        if body.starts_with('#') {
            push_span(
                &mut spans,
                line_offset + trimmed_start,
                line_offset + line.len(),
                TokenKind::Comment,
            );
        } else if matches!(body.trim_end(), "---" | "...") {
            push_span(
                &mut spans,
                line_offset + trimmed_start,
                line_offset + line.len(),
                TokenKind::Separator,
            );
        } else {
            let mut cursor = 0usize;
            // Sequence dashes (`- `) stay plain.
            while body[cursor..].starts_with("- ") {
                push_span(
                    &mut spans,
                    line_offset + trimmed_start + cursor,
                    line_offset + trimmed_start + cursor + 2,
                    TokenKind::Plain,
                );
                cursor += 2;
                while body[cursor..].starts_with(' ') {
                    push_span(
                        &mut spans,
                        line_offset + trimmed_start + cursor,
                        line_offset + trimmed_start + cursor + 1,
                        TokenKind::Plain,
                    );
                    cursor += 1;
                }
            }
            let rest = &body[cursor..];
            let colon = yaml_key_end(rest);
            let is_key = colon.is_some_and(|colon| {
                !rest[..colon].trim().is_empty()
                    && rest[colon..].starts_with(':')
                    && rest[colon + 1..]
                        .chars()
                        .next()
                        .is_none_or(|ch| ch.is_whitespace())
            });
            if let (Some(colon), true) = (colon, is_key) {
                let key = &rest[..colon];
                let key_start = key.len() - key.trim_start().len();
                if key_start > 0 {
                    push_span(
                        &mut spans,
                        line_offset + trimmed_start + cursor,
                        line_offset + trimmed_start + cursor + key_start,
                        TokenKind::Plain,
                    );
                }
                let key_open = cursor + key_start;
                push_span(
                    &mut spans,
                    line_offset + trimmed_start + key_open,
                    line_offset + trimmed_start + cursor + colon,
                    TokenKind::Header,
                );
                push_span(
                    &mut spans,
                    line_offset + trimmed_start + cursor + colon,
                    line_offset + trimmed_start + cursor + colon + 1,
                    TokenKind::Plain,
                );
                let value_start = cursor + colon + 1;
                if yaml_block_scalar_header(&body[value_start..]) {
                    block_indent = Some(indent + 1);
                    push_yaml_value(&mut spans, line_offset + trimmed_start, body, value_start);
                } else {
                    push_yaml_value(&mut spans, line_offset + trimmed_start, body, value_start);
                }
            } else {
                push_yaml_value(&mut spans, line_offset + trimmed_start, body, cursor);
            }
        }
        line_start += line.len();
    }
    spans
}

/// Offset of the `:` ending a YAML key on `line`, ignoring colons inside quotes
/// and flow collections.
fn yaml_key_end(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    let mut depth = 0usize;
    for (index, &byte) in bytes.iter().enumerate() {
        match quote {
            Some(open) if byte == open => quote = None,
            Some(_) => {}
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None if byte == b'[' || byte == b'{' => depth += 1,
            None if byte == b']' || byte == b'}' => depth = depth.saturating_sub(1),
            None if byte == b':' && depth == 0 => return Some(index),
            None => {}
        }
    }
    None
}

fn is_sse_field(name: &str) -> bool {
    matches!(name, "event" | "data" | "id" | "retry")
}

/// UTF-8-safe lexer for `text/event-stream` bodies: field names, comment lines,
/// and JSON payloads inside `data:` fields.
pub fn sse_spans(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let (offset, content) = split_leading_bom(&mut spans, text);
    let mut line_start = 0usize;
    for line in content.split_inclusive('\n') {
        let line_offset = offset + line_start;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.starts_with(':') {
            push_span(
                &mut spans,
                line_offset,
                line_offset + line.len(),
                TokenKind::Comment,
            );
        } else if let Some(colon) = trimmed.find(':') {
            let name = &trimmed[..colon];
            if is_sse_field(name) {
                push_span(
                    &mut spans,
                    line_offset,
                    line_offset + colon,
                    TokenKind::Header,
                );
                push_span(
                    &mut spans,
                    line_offset + colon,
                    line_offset + colon + 1,
                    TokenKind::Plain,
                );
                let value_start = colon + 1;
                let value = &trimmed[value_start..];
                let leading = value.len() - value.trim_start().len();
                let value_body = &value[leading..];
                let value_offset = line_offset + value_start + leading;
                if name == "data" && (value_body.starts_with('{') || value_body.starts_with('[')) {
                    push_span(
                        &mut spans,
                        line_offset + value_start,
                        value_offset,
                        TokenKind::Plain,
                    );
                    push_json(&mut spans, value_offset, value_body, None, None, false);
                    push_span(
                        &mut spans,
                        value_offset + value_body.len(),
                        line_offset + line.len(),
                        TokenKind::Plain,
                    );
                } else {
                    push_span(
                        &mut spans,
                        line_offset + value_start,
                        line_offset + line.len(),
                        TokenKind::Plain,
                    );
                }
            } else {
                push_span(
                    &mut spans,
                    line_offset,
                    line_offset + line.len(),
                    TokenKind::Plain,
                );
            }
        } else {
            push_span(
                &mut spans,
                line_offset,
                line_offset + line.len(),
                TokenKind::Plain,
            );
        }
        line_start += line.len();
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_full_coverage(text: &str, spans: &[Span]) {
        let mut end = 0;
        for span in spans {
            assert_eq!(span.range.start, end);
            assert!(span.range.start < span.range.end);
            assert!(text.is_char_boundary(span.range.start));
            assert!(text.is_char_boundary(span.range.end));
            end = span.range.end;
        }
        assert_eq!(end, text.len());
    }

    fn kind_at(spans: &[Span], offset: usize) -> TokenKind {
        spans
            .iter()
            .find(|span| span.range.contains(&offset))
            .unwrap()
            .kind
    }

    #[test]
    fn highlighting_preserves_utf8_and_only_colors_structural_comments() {
        let text = "@base = {{host}}\n# comment {{ignored}}\n### Unicode 世界\nGET {{base}}/é\nX-Header: {{token}}\n\n# body is literal\n// body also literal\n";
        let known = BTreeSet::from(["host".into()]);
        let spans = http_spans(text, Some(&known));
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find("# comment").unwrap()),
            TokenKind::Comment
        );
        assert_eq!(
            kind_at(&spans, text.find("# body").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(
            kind_at(&spans, text.find("{{host}}").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("{{token}}").unwrap()),
            TokenKind::MissingVariable
        );
    }

    #[test]
    fn json_highlighting_preserves_escaped_strings_numbers_and_unicode() {
        let text = r#"{"世界":"quote: \" emoji 🙂", "value":-1.2e+10,"flag":true,"empty":null}"#;
        let spans = json_spans(text);
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find("\"世界\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("\"quote").unwrap()),
            TokenKind::String
        );
        assert_eq!(
            kind_at(&spans, text.find("-1.2e+10").unwrap()),
            TokenKind::Number
        );
        assert_eq!(
            kind_at(&spans, text.find("true").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&spans, text.find("null").unwrap()),
            TokenKind::Method
        );
    }

    #[test]
    fn unresolved_placeholders_are_classified_as_missing() {
        let text =
            "GET {{ name }}/{{missing}}/{{$randomInt}}\nGET {{open\nnext\n  ?id={{missing}}\n";
        let known = BTreeSet::from(["name".into()]);
        let spans = http_spans(text, Some(&known));
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find("{{ name }}").unwrap()),
            TokenKind::Variable
        );
        for needle in ["{{missing}}", "{{$randomInt}}", "{{open"] {
            assert_eq!(
                kind_at(&spans, text.find(needle).unwrap()),
                TokenKind::MissingVariable,
                "{needle}"
            );
        }
        assert_ne!(
            kind_at(&spans, text.find("next").unwrap()),
            TokenKind::MissingVariable
        );
        assert_eq!(kind_at(&spans, text.find("?id=").unwrap()), TokenKind::Url);
    }

    #[test]
    fn http_json_body_highlights_keys_strings_numbers_keywords_and_variables() {
        let text = "### Create user\nPOST {{base}}/users\nContent-Type: application/json; charset=utf-8\n\n{\n  \"name\": \"{{name}}\",\n  \"id\": {{user1}},\n  \"missing\": \"{{unknown}}\",\n  \"score\": -42.5,\n  \"active\": true,\n  \"deleted\": null\n}\n### Plain body\nPOST {{base}}/raw\nContent-Type: text/plain\n\nnot_json = 123\n### Inferred JSON body\nPOST {{base}}/auto\n\n[{\"ok\": false}]\n";
        let known = BTreeSet::from(["base".into(), "name".into(), "user1".into()]);
        let spans = http_spans(text, Some(&known));
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find("\"name\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("\"{{name}}\"").unwrap()),
            TokenKind::String
        );
        assert_eq!(
            kind_at(&spans, text.find("{{name}}").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("{{user1}}").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("{{unknown}}").unwrap()),
            TokenKind::MissingVariable
        );
        assert_eq!(
            kind_at(&spans, text.find("-42.5").unwrap()),
            TokenKind::Number
        );
        assert_eq!(
            kind_at(&spans, text.find("true").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&spans, text.find("null").unwrap()),
            TokenKind::Method
        );
        assert_eq!(kind_at(&spans, text.find("123").unwrap()), TokenKind::Plain);
        assert_eq!(
            kind_at(&spans, text.find("\"ok\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("false").unwrap()),
            TokenKind::Method
        );
    }

    #[test]
    fn json_body_detection_handles_templates_and_plus_json_content_types() {
        let text = concat!(
            "### Leading variable is not inferred as JSON\n",
            "POST {{base}}/raw\n\n",
            "{{payload}}\n",
            "status=false\n",
            "count=42\n",
            "### Partial template content type falls back to sniffing\n",
            "POST {{base}}/partial\n",
            "Content-Type: application/{{subtype}}\n\n",
            "{\"ok\": true}\n",
            "### Override with template content type falls back to sniffing\n",
            "POST {{base}}/override\n",
            "Content-Type: text/plain\n",
            "Content-Type: {{ct}}\n\n",
            "{\"reverted\": null}\n",
            "### Structured +json suffix (case-insensitive)\n",
            "POST {{base}}/problem\n",
            "Content-Type: application/problem+JSON; charset=utf-8\n\n",
            "\"detail\": 123\n",
            "### Bare +json without type/ is not JSON\n",
            "POST {{base}}/invalid-ct\n",
            "Content-Type: +json\n\n",
            "plain_num = 999\n",
        );
        let known = BTreeSet::from([
            "base".into(),
            "payload".into(),
            "subtype".into(),
            "ct".into(),
        ]);
        let spans = http_spans(text, Some(&known));
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find("{{payload}}").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("false").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(kind_at(&spans, text.find("42").unwrap()), TokenKind::Plain);
        assert_eq!(
            kind_at(&spans, text.find("\"ok\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("true").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&spans, text.find("\"reverted\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("null").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&spans, text.find("\"detail\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("123").unwrap()),
            TokenKind::Number
        );
        assert_eq!(kind_at(&spans, text.find("999").unwrap()), TokenKind::Plain);
    }

    #[test]
    fn json_keywords_and_numbers_respect_word_boundaries() {
        let text = "untrue true_false my_null true_flag foo123 foo-1 123abc 2026-11-30 1.2.3 世界 cafétrue true世界 世界123 123é";
        let spans = json_spans(text);
        assert_full_coverage(text, &spans);
        assert_eq!(
            spans,
            vec![Span {
                range: 0..text.len(),
                kind: TokenKind::Plain,
            }]
        );

        let valid = r#"{"a":[0,-42.5,1.2e+10,2.5e-3,true,false,null]}"#;
        let valid_spans = json_spans(valid);
        assert_full_coverage(valid, &valid_spans);
        for num in ["0", "-42.5", "1.2e+10", "2.5e-3"] {
            assert_eq!(
                kind_at(&valid_spans, valid.find(num).unwrap()),
                TokenKind::Number,
                "{num}"
            );
        }
        for kw in ["true", "false", "null"] {
            assert_eq!(
                kind_at(&valid_spans, valid.find(kw).unwrap()),
                TokenKind::Method,
                "{kw}"
            );
        }
    }

    #[test]
    fn spans_cover_full_source_text() {
        let http = "GET {{base}}/users\n  ?id={{id}}\n";
        let env = "KEY=value\n# comment\n";
        let json = r#"{"a":1,"b":"x"}"#;
        assert_full_coverage(http, &http_spans(http, None));
        assert_full_coverage(env, &env_spans(env, None));
        assert_full_coverage(json, &json_spans(json));
        assert_full_coverage("plain", &plain_spans("plain"));
        assert!(plain_spans("").is_empty());

        let js = "// @timeout 1500\n/* block */\nposterman.script({\n  before(req) {\n    const n = 42;\n    log(`café ${n}`);\n  },\n});\n";
        let js_out = js_spans(js);
        assert_full_coverage(js, &js_out);
        assert_eq!(kind_at(&js_out, js.find("//").unwrap()), TokenKind::Comment);
        assert_eq!(kind_at(&js_out, js.find("/*").unwrap()), TokenKind::Comment);
        assert_eq!(
            kind_at(&js_out, js.find("posterman").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&js_out, js.find("const").unwrap()),
            TokenKind::Method
        );
        assert_eq!(kind_at(&js_out, js.find("42").unwrap()), TokenKind::Number);
        assert_eq!(
            kind_at(&js_out, js.find("`café").unwrap()),
            TokenKind::String
        );
    }

    #[test]
    fn highlights_name_directives_and_cached_vs_uncached_response_refs() {
        let text = concat!(
            "@token = {{auth/login.http#getToken.response.body.access_token}}\n",
            "@same = {{localReq.response.body.$.id}}\n",
            "@broken = {{getToken.response.unknown}}\n",
            "### Get token\n",
            "# @name getToken\n",
            "# @name bad name\n",
            "# @namespace keep-as-comment\n",
            "GET https://example.test/users\n",
            "Authorization: Bearer {{token}}\n",
        );
        let known = BTreeSet::from(["token".into(), "same".into(), "broken".into()]);
        let cached = BTreeSet::from([(PathBuf::from("auth/login.http"), "getToken".into())]);
        let ctx = ResponseHighlightContext {
            current_file: Path::new("users.http"),
            cached_responses: &cached,
        };
        let spans = http_spans_with_responses(text, Some(&known), Some(ctx));
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(
                &spans,
                text.find("{{auth/login.http#getToken.response.body.access_token}}")
                    .unwrap()
            ),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(
                &spans,
                text.find("{{localReq.response.body.$.id}}").unwrap()
            ),
            TokenKind::MissingVariable
        );
        assert_eq!(
            kind_at(&spans, text.find("{{getToken.response.unknown}}").unwrap()),
            TokenKind::MissingVariable
        );
        assert_eq!(
            kind_at(&spans, text.find("@name getToken").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("getToken\n").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("bad name").unwrap()),
            TokenKind::MissingVariable
        );
        assert_eq!(
            kind_at(&spans, text.find("@namespace").unwrap()),
            TokenKind::Comment
        );
    }

    #[test]
    fn standalone_body_and_variable_spans_cover_utf8_and_highlight_json_and_vars() {
        let known = BTreeSet::from(["baseUrl".into(), "name".into()]);
        let cached = BTreeSet::from([(PathBuf::from("auth/login.http"), "login".into())]);
        let ctx = ResponseHighlightContext {
            current_file: Path::new("users.http"),
            cached_responses: &cached,
        };

        let url = "{{baseUrl}}/users/{{missing}}?token={{auth/login.http#login.response.body.tok}}";
        let url_spans = variable_spans_with_responses(url, TokenKind::Url, Some(&known), Some(ctx));
        assert_full_coverage(url, &url_spans);
        assert_eq!(
            kind_at(&url_spans, url.find("{{baseUrl}}").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&url_spans, url.find("/users/").unwrap()),
            TokenKind::Url
        );
        assert_eq!(
            kind_at(&url_spans, url.find("{{missing}}").unwrap()),
            TokenKind::MissingVariable
        );
        assert_eq!(
            kind_at(&url_spans, url.find("{{auth/login.http").unwrap()),
            TokenKind::Variable
        );

        let body = "{\n  \"name\": \"{{name}}\",\n  \"count\": 42,\n  \"ok\": true,\n  \"bad\": \"{{nope}}\"\n}";
        let headers = vec![(
            "Content-Type".into(),
            "application/json; charset=utf-8".into(),
        )];
        assert_eq!(headers_json_content_type(&headers), Some(true));
        let body_spans = body_spans_with_responses(
            body,
            headers_json_content_type(&headers),
            Some(&known),
            Some(ctx),
        );
        assert_full_coverage(body, &body_spans);
        assert_eq!(
            kind_at(&body_spans, body.find("\"name\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&body_spans, body.find("{{name}}").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&body_spans, body.find("42").unwrap()),
            TokenKind::Number
        );
        assert_eq!(
            kind_at(&body_spans, body.find("true").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&body_spans, body.find("{{nope}}").unwrap()),
            TokenKind::MissingVariable
        );

        // Plain body does not highlight JSON numbers/keywords.
        let plain = "count=42 true {{name}}";
        let plain_body = body_spans_with_responses(plain, Some(false), Some(&known), Some(ctx));
        assert_full_coverage(plain, &plain_body);
        assert_eq!(
            kind_at(&plain_body, plain.find("42").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(
            kind_at(&plain_body, plain.find("true").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(
            kind_at(&plain_body, plain.find("{{name}}").unwrap()),
            TokenKind::Variable
        );
    }

    #[test]
    fn highlights_bare_url_empty_name_directive_multiline_json_key_and_bom() {
        let known = BTreeSet::from(["id".into()]);

        // Bare URL with HTTP version highlights URL as Url and version as Plain (not Method/Url).
        let bare = "https://example.test/{{ id }} HTTP/1.1\n";
        let spans = http_spans(bare, Some(&known));
        assert_full_coverage(bare, &spans);
        assert_eq!(kind_at(&spans, 0), TokenKind::Url);
        assert_eq!(
            kind_at(&spans, bare.find("{{ id }}").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, bare.find("HTTP/1.1").unwrap()),
            TokenKind::Plain
        );

        // Empty `# @name` directive emits a MissingVariable error span on `@name`.
        let empty_name = "### Empty name\n# @name   \nGET https://example.test\n";
        let spans = http_spans(empty_name, None);
        assert_full_coverage(empty_name, &spans);
        assert_eq!(
            kind_at(&spans, empty_name.find("@name").unwrap()),
            TokenKind::MissingVariable
        );

        // Multiline JSON key (`"key"\n  : value`) is highlighted as Header in both HTTP and body spans.
        let multiline_http = "POST https://example.test\nContent-Type: application/json\n\n{\n  \"key\"\n  : \"val\"\n}\n### Next\nGET https://example.test\n";
        let spans = http_spans(multiline_http, None);
        assert_full_coverage(multiline_http, &spans);
        assert_eq!(
            kind_at(&spans, multiline_http.find("\"key\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, multiline_http.find("\"val\"").unwrap()),
            TokenKind::String
        );
        assert_eq!(
            kind_at(&spans, multiline_http.find("### Next").unwrap()),
            TokenKind::Separator
        );

        let multiline_body = "{\n  \"key\"\n  : 42\n}";
        let body_spans = body_spans_with_responses(multiline_body, None, None, None);
        assert_full_coverage(multiline_body, &body_spans);
        assert_eq!(
            kind_at(&body_spans, multiline_body.find("\"key\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&body_spans, multiline_body.find("42").unwrap()),
            TokenKind::Number
        );

        // Leading UTF-8 BOM preserves full byte coverage and does not break line-0 tokens.
        let bom_http = "\u{feff}### First\nGET https://example.test\n";
        let bom_spans = http_spans(bom_http, None);
        assert_full_coverage(bom_http, &bom_spans);
        assert_eq!(
            kind_at(&bom_spans, bom_http.find("### First").unwrap()),
            TokenKind::Separator
        );

        let bom_env = "\u{feff}# comment\nKEY=value\n";
        let env_sp = env_spans(bom_env, None);
        assert_full_coverage(bom_env, &env_sp);
        assert_eq!(
            kind_at(&env_sp, bom_env.find("# comment").unwrap()),
            TokenKind::Comment
        );
        assert_eq!(
            kind_at(&env_sp, bom_env.find("KEY=").unwrap()),
            TokenKind::Header
        );

        let bom_json = "\u{feff}{\"a\":1}";
        let json_sp = json_spans(bom_json);
        assert_full_coverage(bom_json, &json_sp);
        assert_eq!(
            kind_at(&json_sp, bom_json.find("\"a\"").unwrap()),
            TokenKind::Header
        );
    }

    #[test]
    fn markup_highlights_tags_attributes_comments_cdata_and_entities() {
        let text = concat!(
            "<?xml version=\"1.0\"?>\n",
            "<!-- note -->\n",
            "<root xmlns:x=\"urn:x\" count='2'>\n",
            "  <![CDATA[<raw> & text]]>\n",
            "  <x:child a=\"1\"/>text &amp; more &#65;\n",
            "</root>\n",
        );
        let spans = markup_spans(text);
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find("<!--").unwrap()),
            TokenKind::Comment
        );
        assert_eq!(
            kind_at(&spans, text.find("<?xml").unwrap()),
            TokenKind::Separator
        );
        assert_eq!(
            kind_at(&spans, text.find("<![CDATA[").unwrap()),
            TokenKind::Separator
        );
        assert_eq!(
            kind_at(&spans, text.find("<raw>").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(
            kind_at(&spans, text.find("root").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&spans, text.find("x:child").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&spans, text.find("xmlns:x").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("\"urn:x\"").unwrap()),
            TokenKind::String
        );
        assert_eq!(
            kind_at(&spans, text.find("'2'").unwrap()),
            TokenKind::String
        );
        assert_eq!(
            kind_at(&spans, text.find("&amp;").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("&#65;").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("count").unwrap()),
            TokenKind::Header
        );

        let html = "<!DOCTYPE html>\n<html lang=\"en\"><body>hi<br></body></html>\n";
        let html_spans = markup_spans(html);
        assert_full_coverage(html, &html_spans);
        assert_eq!(kind_at(&html_spans, 0), TokenKind::Separator);
        assert_eq!(
            kind_at(&html_spans, html.find("lang").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&html_spans, html.find("br").unwrap()),
            TokenKind::Method
        );
    }

    #[test]
    fn markup_highlighting_is_utf8_safe_for_unterminated_constructs() {
        for text in [
            "<a title=\"café 世界\">é</a>",
            "<!-- unterminated 世界",
            "<![CDATA[ unterminated 世界",
            "<!DOCTYPE x [ 世界",
            "<unterminated attr=\"世界\"",
            "text & 世界 &amp",
            "<<>>&;",
            "",
        ] {
            let spans = markup_spans(text);
            assert_full_coverage(text, &spans);
        }
    }

    #[test]
    fn yaml_highlights_keys_scalars_comments_anchors_and_block_scalars() {
        let text = concat!(
            "---\n",
            "# top comment\n",
            "name: \"Ada 世界\"\n",
            "count: 42\n",
            "ratio: -1.5e+3\n",
            "active: true\n",
            "missing: null\n",
            "list:\n",
            "  - one\n",
            "  - 2\n",
            "anchor: &base value\n",
            "alias: *base\n",
            "tagged: !!str 7\n",
            "script: |\n",
            "  line one: not a key\n",
            "  # still scalar\n",
            "url: https://example.test:8443/path\n",
            "empty:\n",
            "...\n",
        );
        let spans = yaml_spans(text);
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find("---").unwrap()),
            TokenKind::Separator
        );
        assert_eq!(
            kind_at(&spans, text.find("...").unwrap()),
            TokenKind::Separator
        );
        assert_eq!(
            kind_at(&spans, text.find("# top comment").unwrap()),
            TokenKind::Comment
        );
        assert_eq!(
            kind_at(&spans, text.find("name:").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("\"Ada 世界\"").unwrap()),
            TokenKind::String
        );
        assert_eq!(kind_at(&spans, text.find("42").unwrap()), TokenKind::Number);
        assert_eq!(
            kind_at(&spans, text.find("-1.5e+3").unwrap()),
            TokenKind::Number
        );
        assert_eq!(
            kind_at(&spans, text.find("true").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&spans, text.find("null").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&spans, text.find("&base").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("*base").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("!!str").unwrap()),
            TokenKind::Separator
        );
        // Block scalar content stays one string, including what looks like a key or comment.
        assert_eq!(
            kind_at(&spans, text.find("line one").unwrap()),
            TokenKind::String
        );
        assert_eq!(
            kind_at(&spans, text.find("# still scalar").unwrap()),
            TokenKind::String
        );
        // A colon inside a URL value does not turn it into a key.
        assert_eq!(
            kind_at(&spans, text.find("https://example.test").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(
            kind_at(&spans, text.find("url:").unwrap()),
            TokenKind::Header
        );
    }

    #[test]
    fn yaml_highlighting_is_utf8_safe_and_handles_odd_input() {
        for text in [
            "key: \"unterminated 世界",
            "- item 世界\n- 2\n",
            "flow: [1, \"two\", {a: b}]\n",
            "\u{feff}key: value\n",
            "just a scalar line 世界\n",
            "",
        ] {
            let spans = yaml_spans(text);
            assert_full_coverage(text, &spans);
        }
        let flow = "flow: [1, \"two\", {a: b}]";
        let spans = yaml_spans(flow);
        assert_eq!(
            kind_at(&spans, flow.find("flow").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, flow.find("\"two\"").unwrap()),
            TokenKind::String
        );
    }

    #[test]
    fn yaml_value_lexing_respects_word_boundaries_and_runs_in_linear_time() {
        let text = concat!(
            "flag: atrue\n",
            "date: 2026-01-01\n",
            "host: myhos123\n",
            "malformed: [1e, 1e+, 1e-, 1., .]\n",
            "valid: [0, -1.5e+3, .5, true, ~, null]\n",
        );
        let spans = yaml_spans(text);
        assert_full_coverage(text, &spans);

        // Embedded keywords and numeric substrings stay Plain.
        assert_eq!(
            kind_at(&spans, text.find("true\n").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(kind_at(&spans, text.find("-01").unwrap()), TokenKind::Plain);
        assert_eq!(kind_at(&spans, text.find("123").unwrap()), TokenKind::Plain);
        for bad in ["1e,", "1e+,", "1e-,", "1.,", ".]"] {
            assert_eq!(
                kind_at(&spans, text.find(bad).unwrap()),
                TokenKind::Plain,
                "{bad} should not be highlighted as a number"
            );
        }

        // Valid numbers and keywords inside flow collections still highlight.
        assert_eq!(kind_at(&spans, text.find("0,").unwrap()), TokenKind::Number);
        assert_eq!(
            kind_at(&spans, text.find("-1.5e+3").unwrap()),
            TokenKind::Number
        );
        assert_eq!(kind_at(&spans, text.find(".5").unwrap()), TokenKind::Number);
        assert_eq!(
            kind_at(&spans, text.find("true,").unwrap()),
            TokenKind::Method
        );
        assert_eq!(kind_at(&spans, text.find('~').unwrap()), TokenKind::Method);
        assert_eq!(
            kind_at(&spans, text.find("null]").unwrap()),
            TokenKind::Method
        );

        // Long non-matching numeric and alpha scalars lex linearly (previously O(N^2)).
        let long_digits = format!("digits: {}x\n", "0".repeat(100_000));
        let long_alpha = format!("token: {}\n", "a".repeat(100_000));
        for large in [&long_digits, &long_alpha] {
            let spans = yaml_spans(large);
            assert_full_coverage(large, &spans);
            assert_eq!(
                kind_at(&spans, large.find(": ").unwrap() + 2),
                TokenKind::Plain
            );
        }
    }

    #[test]
    fn sse_highlights_fields_comments_and_json_data() {
        let text = concat!(
            ": keep-alive\n",
            "event: message\n",
            "id: 42\n",
            "retry: 1500\n",
            "data: {\"a\": 1, \"b\": [true]}\n",
            "data: plain 世界\n",
            "\n",
            "unknown: value\n",
            "no-colon-line\n",
        );
        let spans = sse_spans(text);
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find(": keep-alive").unwrap()),
            TokenKind::Comment
        );
        assert_eq!(
            kind_at(&spans, text.find("event").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("retry").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("\"a\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(kind_at(&spans, text.find("1,").unwrap()), TokenKind::Number);
        assert_eq!(
            kind_at(&spans, text.find("true").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&spans, text.find("plain 世界").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(
            kind_at(&spans, text.find("unknown").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(
            kind_at(&spans, text.find("no-colon-line").unwrap()),
            TokenKind::Plain
        );
    }
}
