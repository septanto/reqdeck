use super::{Span, TokenKind, push_span, split_leading_bom};

/// UTF-8-safe lexer for XML and HTML: tags, attribute names/values, comments,
/// CDATA sections, declarations, and character/entity references.
pub fn markup_spans(text: &str) -> Vec<Span> {
    use crate::markup::{MarkupTokenKind, next_markup_token};

    let mut spans = Vec::new();
    let (offset, content) = split_leading_bom(&mut spans, text);
    let len = content.len();
    let mut i = 0usize;

    while i < len {
        let token = next_markup_token(content, i);
        match token.kind {
            MarkupTokenKind::Comment => {
                push_span(
                    &mut spans,
                    offset + token.start,
                    offset + token.end,
                    TokenKind::Comment,
                );
            }
            MarkupTokenKind::Cdata { body_end } => {
                let open_end = token.start + 9;
                push_span(
                    &mut spans,
                    offset + token.start,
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
                    offset + token.end,
                    TokenKind::Separator,
                );
            }
            MarkupTokenKind::Declaration | MarkupTokenKind::ProcessingInstruction => {
                push_span(
                    &mut spans,
                    offset + token.start,
                    offset + token.end,
                    TokenKind::Separator,
                );
            }
            MarkupTokenKind::Tag { closing } => {
                let tag = &content[token.start..token.end];
                push_markup_tag(&mut spans, offset + token.start, tag);
                if !closing && token.terminated {
                    let body = &tag[1..tag.len().saturating_sub(1)];
                    let name_len = body
                        .find(|ch: char| ch.is_whitespace() || ch == '/')
                        .unwrap_or(body.len());
                    let name = &body[..name_len];
                    let self_closing = body.trim_end().ends_with('/');
                    if !self_closing
                        && (name.eq_ignore_ascii_case("script")
                            || name.eq_ignore_ascii_case("style"))
                    {
                        let raw_end = crate::markup::find_raw_text_close(content, name, token.end)
                            .unwrap_or(len);
                        if raw_end > token.end {
                            push_span(
                                &mut spans,
                                offset + token.end,
                                offset + raw_end,
                                TokenKind::Plain,
                            );
                        }
                        i = raw_end;
                        continue;
                    }
                }
            }
            MarkupTokenKind::Text => {
                push_markup_text(
                    &mut spans,
                    offset + token.start,
                    &content[token.start..token.end],
                );
            }
        }
        i = token.end;
    }
    spans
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
