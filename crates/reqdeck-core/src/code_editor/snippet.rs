//! Single-placeholder snippet expansion (`$0` and `${0:default}`) shared by
//! ReqDeck's JS and `.http` editors.

/// Expanded snippet text with char-indexed cursor/selection offset relative to `text` start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpandedSnippet {
    pub text: String,
    pub cursor_char_offset: usize,
    pub select_char_len: usize,
}

impl ExpandedSnippet {
    /// UTF-8 byte range `(start, len)` of the expanded cursor/selection inside `self.text`.
    pub fn cursor_byte_span(&self) -> (usize, usize) {
        let start = crate::code_editor::char_index_to_byte(&self.text, self.cursor_char_offset);
        if self.select_char_len == 0 {
            return (start, 0);
        }
        let end = crate::code_editor::char_index_to_byte(
            &self.text,
            self.cursor_char_offset + self.select_char_len,
        );
        (start, end.saturating_sub(start))
    }
}

/// Expand a snippet template body with the given line indentation and line ending (`"\n"` or `"\r\n"`).
///
/// Supports:
/// - `$0`: places a collapsed caret at that position.
/// - `${0:default}`: inserts `default` and selects it (`select_char_len = default.chars().count()`).
///
/// If no marker is present, places the caret at the end of the expanded text.
pub fn expand_snippet(body: &str, indent: &str, line_ending: &str) -> ExpandedSnippet {
    let mut text = String::with_capacity(body.len() + indent.len() * 4);
    let mut cursor_char_offset: Option<usize> = None;
    let mut select_char_len = 0usize;
    let mut char_count = 0usize;

    let push_str = |text: &mut String, char_count: &mut usize, s: &str| {
        text.push_str(s);
        *char_count += s.chars().count();
    };

    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            push_str(&mut text, &mut char_count, line_ending);
            if !indent.is_empty() && i + 1 < bytes.len() && bytes[i + 1] != b'\n' {
                push_str(&mut text, &mut char_count, indent);
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'$' && cursor_char_offset.is_none() {
            if body[i..].starts_with("$0") {
                cursor_char_offset = Some(char_count);
                i += 2;
                continue;
            }
            if let Some(rest) = body[i..].strip_prefix("${0:")
                && let Some(close) = find_placeholder_close(rest)
            {
                let placeholder = &rest[..close];
                cursor_char_offset = Some(char_count);
                select_char_len = placeholder.chars().count();
                push_str(&mut text, &mut char_count, placeholder);
                i += "${0:".len() + close + 1;
                continue;
            }
        }
        let ch = body[i..].chars().next().expect("valid UTF-8");
        text.push(ch);
        char_count += 1;
        i += ch.len_utf8();
    }

    ExpandedSnippet {
        text,
        cursor_char_offset: cursor_char_offset.unwrap_or(char_count),
        select_char_len,
    }
}

/// Find the matching closing `}` for a `${0:...}` placeholder, honoring nested `{` / `}`
/// pairs (such as `{{token}}` inside `Authorization: ${0:Bearer {{token}}}`).
fn find_placeholder_close(rest: &str) -> Option<usize> {
    let mut depth = 1usize;
    for (idx, b) in rest.bytes().enumerate() {
        match b {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_snippet_handles_nested_braces_inside_placeholder() {
        let expanded = expand_snippet("Authorization: ${0:Bearer {{token}}}", "", "\n");
        assert_eq!(expanded.text, "Authorization: Bearer {{token}}");
        let (start, len) = expanded.cursor_byte_span();
        assert_eq!(&expanded.text[start..start + len], "Bearer {{token}}");
    }
}
