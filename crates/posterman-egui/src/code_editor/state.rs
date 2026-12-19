use crate::code_editor::{galley_cache::LineGalleyCache, layout::LineHeightTable};
use posterman_core::{
    code_editor::{EditHistory, LineIndex, Selection, clamp_to_char_boundary, ops},
    editor::EditorBuffer,
};
use std::ops::Range;

/// How the viewport should scroll to keep the primary caret visible.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScrollRequest {
    /// Scroll the minimum amount needed to bring the caret into view (typing, arrows, drag).
    Minimal,
    /// Center the caret vertically in the viewport (programmatic jumps, snippet inserts).
    Center,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(crate) enum DragMode {
    #[default]
    Char,
    Word(Range<usize>),
    Line(Range<usize>),
}

/// Retained UI state for a single open buffer in the custom code editor.
#[derive(Default)]
pub struct CodeEditorState {
    pub line_index: LineIndex,
    pub selection: Selection,
    pub history: EditHistory,
    pub cache: LineGalleyCache,
    pub height_table: LineHeightTable,
    pub preferred_x: Option<f32>,
    pub max_unwrapped_width: f32,
    pub ime_preedit: Option<String>,
    pub ime_interrupt: bool,
    pub scroll_request: Option<ScrollRequest>,
    pub request_focus: bool,
    pub last_activity_time: f64,
    last_buffer_rev: Option<u64>,
    pub(crate) drag_mode: DragMode,
}

impl CodeEditorState {
    #[allow(dead_code)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Reset all retained state (e.g. on workspace or file switch).
    #[allow(dead_code)]
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Ensure `line_index`, `selection`, and `history` are synchronized with `buffer`.
    ///
    /// Detects external mutations (Cards edits, file reload, external `set_text`) via
    /// `buffer.revision()`, rebuilding `line_index`, clamping `selection` to UTF-8 char
    /// boundaries, breaking undo coalescing, and clearing any stale IME preedit.
    pub fn sync_buffer(&mut self, buffer: &EditorBuffer) {
        let rev = buffer.revision();
        if self.last_buffer_rev == Some(rev) && self.line_index.text_len() == buffer.text().len() {
            self.selection = self.selection.clamp(buffer.text());
            return;
        }
        self.line_index = LineIndex::from_text(buffer.text());
        self.selection = self.selection.clamp(buffer.text());
        self.history.break_group();
        self.ime_preedit = None;
        self.preferred_x = None;
        self.max_unwrapped_width = 0.0;
        self.last_buffer_rev = Some(rev);
    }

    /// Record that `self` just mutated `buffer` in place so `sync_buffer` won't treat
    /// our own edit as an external mutation on the next frame.
    pub(crate) fn record_internal_rev(&mut self, buffer: &EditorBuffer) {
        self.last_buffer_rev = Some(buffer.revision());
    }

    /// Jump caret (and optional selection end) to `byte_offset`, scrolling it to the center.
    #[allow(dead_code)]
    pub fn jump_to(
        &mut self,
        buffer: &EditorBuffer,
        byte_offset: usize,
        select_end: Option<usize>,
        align: ScrollRequest,
    ) {
        self.sync_buffer(buffer);
        let start = clamp_to_char_boundary(buffer.text(), byte_offset);
        self.selection = match select_end {
            Some(end) => {
                let end = clamp_to_char_boundary(buffer.text(), end);
                if end > start {
                    Selection::new(start, end)
                } else {
                    Selection::collapsed(start)
                }
            }
            None => Selection::collapsed(start),
        };
        self.history.break_group();
        self.preferred_x = None;
        self.ime_preedit = None;
        self.ime_interrupt = true;
        self.scroll_request = Some(align);
    }

    /// Replace `range` with `replacement` and set `new_selection` as a single undo group
    /// (used for JS snippet insertion and future autocomplete commits).
    #[allow(dead_code)]
    pub fn insert_snippet(
        &mut self,
        buffer: &mut EditorBuffer,
        range: Range<usize>,
        replacement: &str,
        new_selection: Selection,
        now_ms: u64,
    ) -> bool {
        self.sync_buffer(buffer);
        let changed = ops::replace_range_with_selection(
            buffer,
            &mut self.line_index,
            &mut self.selection,
            &mut self.history,
            range,
            replacement,
            new_selection,
            now_ms,
        );
        if changed {
            self.record_internal_rev(buffer);
        }
        self.preferred_x = None;
        self.ime_preedit = None;
        self.scroll_request = Some(ScrollRequest::Center);
        changed
    }
}
