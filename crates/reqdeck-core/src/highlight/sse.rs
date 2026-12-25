use super::{Span, TokenKind, json::push_json, push_span, split_leading_bom};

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
