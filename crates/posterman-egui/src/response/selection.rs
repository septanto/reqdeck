use super::json_view::close_token;
use eframe::egui;
use posterman_core::json_tree::{JsonRow, JsonRowKind, JsonTree};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct JsonCursor {
    pub row_idx: usize,
    pub ccursor: usize,
}

#[derive(Default)]
pub(crate) struct JsonSelection {
    pub anchor: Option<JsonCursor>,
    pub head: Option<JsonCursor>,
    pub is_dragging: bool,
}

impl JsonSelection {
    pub fn clear(&mut self) {
        self.anchor = None;
        self.head = None;
        self.is_dragging = false;
    }

    pub fn has_selection(&self) -> bool {
        matches!((self.anchor, self.head), (Some(a), Some(b)) if a != b)
    }

    pub fn range(&self) -> Option<(JsonCursor, JsonCursor)> {
        let (Some(a), Some(b)) = (self.anchor, self.head) else {
            return None;
        };
        if a == b {
            None
        } else if a <= b {
            Some((a, b))
        } else {
            Some((b, a))
        }
    }
}

pub(super) fn paint_galley_selection(
    galley: &mut std::sync::Arc<egui::Galley>,
    visuals: &egui::Visuals,
    min_c: usize,
    max_c: usize,
) {
    if min_c >= max_c {
        return;
    }
    let range = egui::text_selection::CCursorRange::two(
        egui::text::CCursor::new(min_c),
        egui::text::CCursor::new(max_c),
    );
    egui::text_selection::visuals::paint_text_selection(galley, visuals, &range, None);
}

fn row_text_for_copy(tree: &JsonTree, row: &JsonRow) -> String {
    if matches!(row.kind, JsonRowKind::ContainerOpen { collapsed: true })
        && let Some(node) = tree.node(row.node_id)
    {
        let mut out = String::new();
        if let Some(key) = node.quoted_key() {
            out.push_str(key);
            out.push_str(": ");
        }
        out.push(if node.is_object() { '{' } else { '[' });
        out.push(' ');
        out.push_str(close_token(node.is_object(), node.has_trailing_comma));
        return out;
    }
    tree.row_display_text(row)
}

pub(super) fn extract_selected_text(
    tree: &JsonTree,
    rows: &[JsonRow],
    start: JsonCursor,
    end: JsonCursor,
) -> String {
    if start.row_idx >= rows.len() || start > end {
        return String::new();
    }
    let end_row = end.row_idx.min(rows.len() - 1);
    if start.row_idx == end_row {
        let text = row_text_for_copy(tree, &rows[start.row_idx]);
        return slice_chars(&text, start.ccursor, end.ccursor).to_owned();
    }

    let mut out = String::new();
    for (i, row) in rows[start.row_idx..=end_row].iter().enumerate() {
        let row_idx = start.row_idx + i;
        let text = row_text_for_copy(tree, row);
        let char_len = text.chars().count();
        if i > 0 {
            out.push('\n');
        }
        if row_idx == start.row_idx {
            if start.ccursor == 0 {
                for _ in 0..row.depth {
                    out.push_str("  ");
                }
            }
            out.push_str(slice_chars(&text, start.ccursor, char_len));
        } else if row_idx == end_row {
            let slice = slice_chars(&text, 0, end.ccursor);
            if !slice.is_empty() {
                for _ in 0..row.depth {
                    out.push_str("  ");
                }
                out.push_str(slice);
            }
        } else {
            for _ in 0..row.depth {
                out.push_str("  ");
            }
            out.push_str(&text);
        }
    }
    out
}

pub(super) fn word_range_at(text: &str, ccursor: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return (0, 0);
    }
    let idx = ccursor.min(chars.len().saturating_sub(1));
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    if is_word(chars[idx]) {
        let mut start = idx;
        while start > 0 && is_word(chars[start - 1]) {
            start -= 1;
        }
        let mut end = idx + 1;
        while end < chars.len() && is_word(chars[end]) {
            end += 1;
        }
        (start, end)
    } else {
        (idx, (idx + 1).min(chars.len()))
    }
}

fn slice_chars(s: &str, start_char: usize, end_char: usize) -> &str {
    if start_char >= end_char {
        return "";
    }
    let mut start_byte = s.len();
    let mut end_byte = s.len();
    for (ci, (bi, _)) in s.char_indices().enumerate() {
        if ci == start_char {
            start_byte = bi;
        }
        if ci == end_char {
            end_byte = bi;
            break;
        }
    }
    if start_byte >= end_byte {
        ""
    } else {
        &s[start_byte..end_byte]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_selected_text_handles_single_and_multi_line_with_indentation() {
        let tree = JsonTree::parse(
            "{\n  \"user\": {\n    \"name\": \"Ada\",\n    \"role\": \"admin\"\n  }\n}",
        )
        .unwrap();
        let rows = tree.visible_rows(&Default::default(), "");

        // Single-line substring: no indentation prefix added.
        let single = extract_selected_text(
            &tree,
            &rows,
            JsonCursor {
                row_idx: 2,
                ccursor: 9,
            },
            JsonCursor {
                row_idx: 2,
                ccursor: 12,
            },
        );
        assert_eq!(single, "Ada");

        // Multi-line selection across container open and indented leaves.
        let multi = extract_selected_text(
            &tree,
            &rows,
            JsonCursor {
                row_idx: 1,
                ccursor: 0,
            },
            JsonCursor {
                row_idx: 3,
                ccursor: 15,
            },
        );
        assert_eq!(
            multi,
            "  \"user\": {\n    \"name\": \"Ada\",\n    \"role\": \"admin\""
        );
    }

    #[test]
    fn word_range_at_selects_identifiers_and_punctuation() {
        let line = "\"name\": \"Ada_Lovelace\",";
        assert_eq!(slice_chars(line, 1, 5), "name");
        let (s, e) = word_range_at(line, 2);
        assert_eq!(slice_chars(line, s, e), "name");
        let (s, e) = word_range_at(line, 11);
        assert_eq!(slice_chars(line, s, e), "Ada_Lovelace");
    }
}
