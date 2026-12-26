use crate::code_editor::{galley_cache::LineGalleyCache, layout::LineHeightTable};
use reqdeck_core::{
    code_editor::{EditCtx, EditHistory, LineIndex, Selection, clamp_to_char_boundary},
    editor::EditorBuffer,
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
};

fn hash_text(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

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
    last_text_hash: Option<u64>,
    cached_head_char: Option<(u64, usize, usize)>,
    pub(crate) drag_mode: DragMode,
}

impl CodeEditorState {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Release GPU/layout caches (`LineGalleyCache`, `LineHeightTable`) when a file is
    /// no longer active, while preserving lightweight `Selection` and `EditHistory`.
    pub fn clear_render_caches(&mut self) {
        self.cache.clear();
        self.height_table.clear();
        self.max_unwrapped_width = 0.0;
    }

    /// Return the 0-based UTF-8 scalar (`char`) index of `selection.head`, cached by
    /// `(buffer.revision(), selection.head)` so idle frames do `O(1)` work instead of scanning.
    pub fn head_char_index(&mut self, buffer: &EditorBuffer) -> usize {
        let rev = buffer.revision();
        let head = self.selection.head;
        if let Some((cached_rev, cached_head, cached_char)) = self.cached_head_char
            && cached_rev == rev
            && cached_head == head
        {
            return cached_char;
        }
        let char_idx = reqdeck_core::code_editor::byte_to_char_index(buffer.text(), head);
        self.cached_head_char = Some((rev, head, char_idx));
        char_idx
    }

    /// Ensure `line_index`, `selection`, and `history` are synchronized with `buffer`.
    ///
    /// Detects external mutations (Cards edits, disk reloads with changed content, external `set_text`)
    /// via `(buffer.revision(), text_hash)`:
    /// - Reopening the same file with identical text keeps `history` intact.
    /// - Genuine external text changes rebuild `line_index`, clamp `selection`, and clear stale `history`.
    pub fn sync_buffer(&mut self, buffer: &EditorBuffer) {
        let rev = buffer.revision();
        let text = buffer.text();
        if self.last_buffer_rev == Some(rev) && self.line_index.text_len() == text.len() {
            self.selection = self.selection.clamp(text);
            return;
        }
        let text_hash = hash_text(text);
        let content_unchanged =
            self.last_text_hash == Some(text_hash) && self.line_index.text_len() == text.len();
        if content_unchanged {
            self.selection = self.selection.clamp(text);
            self.last_buffer_rev = Some(rev);
            return;
        }

        self.line_index = LineIndex::from_text(text);
        self.selection = self.selection.clamp(text);
        self.history.clear();
        self.ime_preedit = None;
        self.preferred_x = None;
        self.max_unwrapped_width = 0.0;
        self.last_buffer_rev = Some(rev);
        self.last_text_hash = Some(text_hash);
    }

    /// Record that `self` just mutated `buffer` in place so `sync_buffer` won't treat
    /// our own edit as an external mutation on the next frame.
    pub(crate) fn record_internal_rev(&mut self, buffer: &EditorBuffer) {
        self.last_buffer_rev = Some(buffer.revision());
        self.last_text_hash = Some(hash_text(buffer.text()));
    }

    /// Jump caret (and optional selection end) to `byte_offset`, scrolling it to the center.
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

    /// Build an [`EditCtx`] borrowing `buffer` alongside this state's index, selection, and history.
    pub(crate) fn edit_ctx<'a>(&'a mut self, buffer: &'a mut EditorBuffer) -> EditCtx<'a> {
        EditCtx::new(
            buffer,
            &mut self.line_index,
            &mut self.selection,
            &mut self.history,
        )
    }

    /// Replace `range` with `replacement` and set `new_selection` as a single undo group
    /// (used for snippet insertion and autocomplete commits).
    pub fn insert_snippet(
        &mut self,
        buffer: &mut EditorBuffer,
        range: Range<usize>,
        replacement: &str,
        new_selection: Selection,
        now_ms: u64,
    ) -> bool {
        self.sync_buffer(buffer);
        let changed = self.edit_ctx(buffer).replace_range_with_selection(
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
