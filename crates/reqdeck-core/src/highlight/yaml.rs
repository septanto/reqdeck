use super::{Span, TokenKind, push_span, split_leading_bom};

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
            None if byte == b'#'
                && depth == 0
                && (index == 0 || bytes[index - 1].is_ascii_whitespace()) =>
            {
                return None;
            }
            None if byte == b'[' || byte == b'{' => depth += 1,
            None if byte == b']' || byte == b'}' => depth = depth.saturating_sub(1),
            None if byte == b':' && depth == 0 => return Some(index),
            None => {}
        }
    }
    None
}
