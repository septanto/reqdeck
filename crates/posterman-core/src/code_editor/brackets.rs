use crate::highlight::{Span, TokenKind};

fn is_ignored_kind(kind: TokenKind) -> bool {
    matches!(kind, TokenKind::String | TokenKind::Comment)
}

fn span_at_byte(spans: &[Span], byte: usize) -> Option<(usize, &Span)> {
    let idx = spans.partition_point(|s| s.range.end <= byte);
    let span = spans.get(idx)?;
    if span.range.start <= byte && byte < span.range.end {
        Some((idx, span))
    } else {
        None
    }
}

fn is_ignored_byte(spans: &[Span], byte: usize) -> bool {
    span_at_byte(spans, byte).is_some_and(|(_, s)| is_ignored_kind(s.kind))
}

fn bracket_pair(byte: u8) -> Option<(u8, u8, bool)> {
    match byte {
        b'(' => Some((b'(', b')', true)),
        b'{' => Some((b'{', b'}', true)),
        b'[' => Some((b'[', b']', true)),
        b')' => Some((b'(', b')', false)),
        b'}' => Some((b'{', b'}', false)),
        b']' => Some((b'[', b']', false)),
        _ => None,
    }
}

/// Find the byte offsets `(open_byte, close_byte)` of the matching bracket pair adjacent to
/// `cursor_byte` (`()` / `{}` / `[]`), skipping brackets inside `TokenKind::String` and
/// `TokenKind::Comment` spans.
///
/// Inspects the byte at `cursor_byte` first, then the byte immediately preceding `cursor_byte`.
pub fn find_matching_bracket(
    text: &str,
    cursor_byte: usize,
    spans: &[Span],
) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return None;
    }

    let pos = if cursor_byte < bytes.len()
        && bracket_pair(bytes[cursor_byte]).is_some()
        && !is_ignored_byte(spans, cursor_byte)
    {
        cursor_byte
    } else if cursor_byte > 0
        && cursor_byte <= bytes.len()
        && bracket_pair(bytes[cursor_byte - 1]).is_some()
        && !is_ignored_byte(spans, cursor_byte - 1)
    {
        cursor_byte - 1
    } else {
        return None;
    };

    let (open, close, forward) = bracket_pair(bytes[pos])?;

    if forward {
        let mut depth = 1usize;
        let mut i = pos + 1;
        let mut span_idx = spans.partition_point(|s| s.range.end <= i);

        while i < bytes.len() {
            while let Some(span) = spans.get(span_idx) {
                if span.range.end <= i {
                    span_idx += 1;
                } else {
                    break;
                }
            }
            if let Some(span) = spans.get(span_idx)
                && span.range.start <= i
                && i < span.range.end
                && is_ignored_kind(span.kind)
            {
                i = span.range.end;
                span_idx += 1;
                continue;
            }

            let b = bytes[i];
            if b == open {
                depth += 1;
            } else if b == close {
                depth -= 1;
                if depth == 0 {
                    return Some((pos, i));
                }
            }
            i += 1;
        }
        None
    } else {
        if pos == 0 {
            return None;
        }
        let mut depth = 1usize;
        let mut i = pos;
        let mut span_idx = spans.partition_point(|s| s.range.start < i);

        while i > 0 {
            i -= 1;
            while span_idx > 0 && spans[span_idx - 1].range.start > i {
                span_idx -= 1;
            }
            if span_idx > 0 {
                let span = &spans[span_idx - 1];
                if span.range.start <= i && i < span.range.end && is_ignored_kind(span.kind) {
                    i = span.range.start;
                    span_idx -= 1;
                    continue;
                }
            }

            let b = bytes[i];
            if b == close {
                depth += 1;
            } else if b == open {
                depth -= 1;
                if depth == 0 {
                    return Some((i, pos));
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::highlight::js_spans;

    #[test]
    fn matches_nested_brackets_forward_and_backward() {
        let src = "beforeEach((req, ctx) => { const x = [1, (2 + 3)]; });";
        let spans = js_spans(src);

        let outer_open = src.find('(').unwrap();
        let outer_close = src.rfind(')').unwrap();
        assert_eq!(
            find_matching_bracket(src, outer_open, &spans),
            Some((outer_open, outer_close))
        );
        assert_eq!(
            find_matching_bracket(src, outer_close + 1, &spans),
            Some((outer_open, outer_close))
        );

        let brace_open = src.find('{').unwrap();
        let brace_close = src.rfind('}').unwrap();
        assert_eq!(
            find_matching_bracket(src, brace_open, &spans),
            Some((brace_open, brace_close))
        );
        assert_eq!(
            find_matching_bracket(src, brace_close, &spans),
            Some((brace_open, brace_close))
        );

        let arr_open = src.find('[').unwrap();
        let arr_close = src.find(']').unwrap();
        assert_eq!(
            find_matching_bracket(src, arr_open + 1, &spans),
            Some((arr_open, arr_close))
        );
        assert_eq!(
            find_matching_bracket(src, arr_close + 1, &spans),
            Some((arr_open, arr_close))
        );
    }

    #[test]
    fn ignores_brackets_inside_strings_and_comments() {
        let src = "function f() { const s = \"}\"; /* } */ // }\n  return [\"(\"]; }";
        let spans = js_spans(src);

        let brace_open = src.find('{').unwrap();
        let brace_close = src.rfind('}').unwrap();
        assert_eq!(
            find_matching_bracket(src, brace_open, &spans),
            Some((brace_open, brace_close))
        );
        assert_eq!(
            find_matching_bracket(src, brace_close + 1, &spans),
            Some((brace_open, brace_close))
        );

        // Cursor on a bracket inside a string returns None.
        let string_brace = src.find("\"}\"").unwrap() + 1;
        assert_eq!(find_matching_bracket(src, string_brace, &spans), None);
    }

    #[test]
    fn returns_none_for_unmatched_or_non_bracket() {
        let src = "const x = (1 + 2;";
        let spans = js_spans(src);
        let open = src.find('(').unwrap();
        assert_eq!(find_matching_bracket(src, open, &spans), None);
        assert_eq!(find_matching_bracket(src, 0, &spans), None);
        assert_eq!(find_matching_bracket("", 0, &[]), None);
    }
}
