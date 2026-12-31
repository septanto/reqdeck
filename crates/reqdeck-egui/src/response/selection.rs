use eframe::egui;
use reqdeck_core::json_tree::JsonTextCursor;

#[derive(Default)]
pub(crate) struct JsonSelection {
    pub anchor: Option<JsonTextCursor>,
    pub head: Option<JsonTextCursor>,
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

    pub fn range(&self) -> Option<(JsonTextCursor, JsonTextCursor)> {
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
