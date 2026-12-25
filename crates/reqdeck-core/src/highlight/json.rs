use super::{
    ResponseHighlightContext, Span, TokenKind,
    http::{push_placeholder, push_variables},
    push_span, split_leading_bom,
};
use std::collections::BTreeSet;

/// A small JSON lexer for request and response display; formatting/validity is
/// handled by serde_json. Byte ranges always follow UTF-8 boundaries, including escapes.
pub fn json_spans(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let (offset, content) = split_leading_bom(&mut spans, text);
    push_json(&mut spans, offset, content, None, None, false);
    spans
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

pub(super) fn push_json(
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
