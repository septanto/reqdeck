use super::{
    ResponseHighlightContext, Span, TokenKind, json::push_json, push_span, split_leading_bom,
};
use std::collections::BTreeSet;

pub(super) fn push_placeholder(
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

pub(super) fn push_variables(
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
    match crate::env::parse_process_env_ref(name) {
        Ok(Some(env_name)) => {
            let resolved = known.is_none()
                || std::env::var_os(env_name)
                    .and_then(|val| val.into_string().ok())
                    .is_some();
            return if resolved {
                TokenKind::Variable
            } else {
                TokenKind::MissingVariable
            };
        }
        Err(_) => return TokenKind::MissingVariable,
        Ok(None) => {}
    }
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

/// Find the byte length of the leading token on a request line, skipping whitespace
/// inside `{{...}}` placeholders.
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
    let media = crate::response_format::media_type(value);
    if media.is_empty() || media.contains("{{") {
        None
    } else {
        Some(
            crate::response_format::content_type_format(value)
                == Some(crate::response_format::ResponseFormat::Json),
        )
    }
}

/// Inspect parsed request headers to determine whether the body should be highlighted as JSON.
/// Follows the same last-header-wins rule as `http_spans_with_responses`.
pub fn headers_json_content_type(headers: &[(String, String)]) -> Option<bool> {
    crate::response_format::header_content_type(headers).and_then(is_json_content_type)
}

/// Highlight a single `< path` or `<@ path` file directive line, returning `true` if matched.
fn push_file_directive_line(
    spans: &mut Vec<Span>,
    offset: usize,
    line: &str,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) -> bool {
    let Some(directive) = crate::body::parse_file_directive(line) else {
        return false;
    };
    let op = match directive.kind {
        crate::body::FileDirectiveKind::Binary => "<",
        crate::body::FileDirectiveKind::Template => "<@",
    };
    let trimmed_start = line.trim_start();
    let leading = line.len() - trimmed_start.len();
    let op_end = leading + op.len();
    let after_op = &line[op_end..];
    let path_trimmed_start = after_op.trim_start();
    let ws_after_op = after_op.len() - path_trimmed_start.len();
    let path_start = op_end + ws_after_op;
    let path_end = path_start + directive.path.len();

    push_span(spans, offset, offset + leading, TokenKind::Plain);
    push_span(spans, offset + leading, offset + op_end, TokenKind::Method);
    push_span(
        spans,
        offset + op_end,
        offset + path_start,
        TokenKind::Plain,
    );
    push_variables(
        spans,
        offset + path_start,
        &line[path_start..path_end],
        TokenKind::Url,
        known,
        responses,
    );
    push_span(
        spans,
        offset + path_end,
        offset + line.len(),
        TokenKind::Plain,
    );
    true
}

fn push_multipart_body(
    spans: &mut Vec<Span>,
    mut offset: usize,
    body: &str,
    boundary: &str,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum PartSection {
        Preamble,
        Headers,
        Body,
    }

    let delim = format!("--{boundary}");
    let closing = format!("--{boundary}--");
    let mut section = PartSection::Preamble;

    for line in body.split_inclusive('\n') {
        let stripped = line
            .strip_suffix("\r\n")
            .or_else(|| line.strip_suffix('\n'))
            .unwrap_or(line);
        if stripped == delim {
            push_span(spans, offset, offset + line.len(), TokenKind::Separator);
            section = PartSection::Headers;
        } else if stripped == closing {
            push_span(spans, offset, offset + line.len(), TokenKind::Separator);
            section = PartSection::Preamble;
        } else {
            match section {
                PartSection::Headers => {
                    if stripped.trim().is_empty() {
                        push_span(spans, offset, offset + line.len(), TokenKind::Plain);
                        section = PartSection::Body;
                    } else if let Some(colon) = line.find(':') {
                        push_variables(
                            spans,
                            offset,
                            &line[..colon + 1],
                            TokenKind::Header,
                            known,
                            responses,
                        );
                        push_variables(
                            spans,
                            offset + colon + 1,
                            &line[colon + 1..],
                            TokenKind::Plain,
                            known,
                            responses,
                        );
                    } else {
                        push_variables(spans, offset, line, TokenKind::Plain, known, responses);
                    }
                }
                PartSection::Body => {
                    if !push_file_directive_line(spans, offset, line, known, responses) {
                        push_variables(spans, offset, line, TokenKind::Plain, known, responses);
                    }
                }
                PartSection::Preamble => {
                    push_variables(spans, offset, line, TokenKind::Plain, known, responses);
                }
            }
        }
        offset += line.len();
    }
}

fn push_body_slice(
    spans: &mut Vec<Span>,
    offset: usize,
    body: &str,
    is_json: Option<bool>,
    multipart_boundary: Option<&str>,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) {
    if let Some(boundary) = multipart_boundary {
        push_multipart_body(spans, offset, body, boundary, known, responses);
        return;
    }
    if crate::body::parse_whole_body_file_directive(body).is_some() {
        let mut cursor = offset;
        for line in body.split_inclusive('\n') {
            if !push_file_directive_line(spans, cursor, line, known, responses) {
                push_span(spans, cursor, cursor + line.len(), TokenKind::Plain);
            }
            cursor += line.len();
        }
        return;
    }
    if is_json == Some(true) {
        push_json(spans, offset, body, known, responses, true);
    } else {
        push_variables(spans, offset, body, TokenKind::Plain, known, responses);
    }
}

/// Highlight a standalone request body (JSON when indicated by `Content-Type` or sniffed from
/// the first non-empty line, otherwise plain text), including `{{variable}}` and response-ref
/// placeholders.
pub fn body_spans_with_responses(
    text: &str,
    is_json: Option<bool>,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) -> Vec<Span> {
    body_spans_with_multipart(text, is_json, None, known, responses)
}

/// Highlight a standalone request body with optional multipart boundary context, `< path` /
/// `<@ path` file directives, JSON syntax, and `{{variable}}` placeholders.
pub fn body_spans_with_multipart(
    text: &str,
    mut is_json: Option<bool>,
    multipart_boundary: Option<&str>,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) -> Vec<Span> {
    let mut spans = Vec::new();
    let (offset, body) = split_leading_bom(&mut spans, text);
    if multipart_boundary.is_none() && is_json.is_none() {
        for line in body.split_inclusive('\n') {
            let trimmed = line.trim_start();
            if !trimmed.is_empty() {
                is_json = Some(!trimmed.starts_with("{{") && trimmed.starts_with(['{', '[']));
                break;
            }
        }
    }
    push_body_slice(
        &mut spans,
        offset,
        body,
        is_json,
        multipart_boundary,
        known,
        responses,
    );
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
    use crate::parser::{HttpLineKind, scan_http_lines};

    let mut spans = Vec::new();
    let _ = split_leading_bom(&mut spans, text);
    let mut json_content_type: Option<bool> = None;
    let mut multipart_boundary: Option<String> = None;
    let mut active_body: Option<(usize, Option<bool>, Option<String>)> = None;

    let flush_body = |spans: &mut Vec<Span>,
                      start: usize,
                      end: usize,
                      is_json: Option<bool>,
                      boundary: Option<&str>| {
        if start >= end {
            return;
        }
        let slice = &text[start..end];
        push_body_slice(spans, start, slice, is_json, boundary, known, responses);
    };

    for scanned in scan_http_lines(text) {
        let offset = scanned.offset;
        let line = scanned.text;
        match scanned.kind {
            HttpLineKind::Separator => {
                if let Some((start, is_json, boundary)) = active_body.take() {
                    flush_body(&mut spans, start, offset, is_json, boundary.as_deref());
                }
                json_content_type = None;
                multipart_boundary = None;
                push_span(
                    &mut spans,
                    offset,
                    offset + line.len(),
                    TokenKind::Separator,
                );
            }
            HttpLineKind::PreambleComment => {
                if !push_name_directive(&mut spans, offset, line) {
                    push_span(&mut spans, offset, offset + line.len(), TokenKind::Comment);
                }
            }
            HttpLineKind::PreambleVariable => {
                push_assignment(&mut spans, offset, line, known, responses);
            }
            HttpLineKind::PreambleBlank => {
                push_variables(&mut spans, offset, line, TokenKind::Plain, known, responses);
            }
            HttpLineKind::RequestLine => {
                let trimmed = line.trim_start();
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
                json_content_type = None;
                multipart_boundary = None;
            }
            HttpLineKind::HeaderComment => {
                push_span(&mut spans, offset, offset + line.len(), TokenKind::Comment);
            }
            HttpLineKind::QueryContinuation => {
                push_variables(&mut spans, offset, line, TokenKind::Url, known, responses);
            }
            HttpLineKind::Header => {
                if let Some(colon) = line.find(':') {
                    if line[..colon].trim().eq_ignore_ascii_case("content-type") {
                        let header_val = &line[colon + 1..];
                        json_content_type = is_json_content_type(header_val);
                        multipart_boundary = crate::body::extract_multipart_boundary(&[(
                            "Content-Type".to_owned(),
                            header_val.trim().to_owned(),
                        )]);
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
                    push_variables(&mut spans, offset, line, TokenKind::Plain, known, responses);
                }
            }
            HttpLineKind::BodySeparator => {
                push_span(&mut spans, offset, offset + line.len(), TokenKind::Plain);
                active_body = Some((
                    offset + line.len(),
                    json_content_type,
                    multipart_boundary.clone(),
                ));
            }
            HttpLineKind::Body => {
                if let Some((_, is_json, boundary)) = &mut active_body {
                    let trimmed = line.trim_start();
                    if boundary.is_none() && is_json.is_none() && !trimmed.is_empty() {
                        *is_json =
                            Some(!trimmed.starts_with("{{") && trimmed.starts_with(['{', '[']));
                    }
                }
            }
        }
    }
    if let Some((start, is_json, boundary)) = active_body {
        flush_body(&mut spans, start, text.len(), is_json, boundary.as_deref());
    }
    spans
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
