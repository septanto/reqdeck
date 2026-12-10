use eframe::egui;
use posterman_core::json_tree::{JsonRow, JsonTextCursor, JsonTree};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct JsonCursor {
    pub row_idx: usize,
    pub ccursor: usize,
}

impl From<JsonCursor> for JsonTextCursor {
    fn from(cursor: JsonCursor) -> Self {
        Self {
            row_idx: cursor.row_idx,
            char_offset: cursor.ccursor,
        }
    }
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

pub(super) fn extract_selected_text(
    tree: &JsonTree,
    rows: &[JsonRow],
    start: JsonCursor,
    end: JsonCursor,
) -> String {
    tree.extract_text_range(rows, start.into(), end.into())
}

pub(super) fn word_range_at(text: &str, ccursor: usize) -> (usize, usize) {
    posterman_core::json_tree::word_range_at(text, ccursor)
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
        let slice = |s: &str, start: usize, end: usize| -> String {
            s.chars()
                .skip(start)
                .take(end.saturating_sub(start))
                .collect()
        };
        assert_eq!(slice(line, 1, 5), "name");
        let (s, e) = word_range_at(line, 2);
        assert_eq!(slice(line, s, e), "name");
        let (s, e) = word_range_at(line, 11);
        assert_eq!(slice(line, s, e), "Ada_Lovelace");
    }
}
