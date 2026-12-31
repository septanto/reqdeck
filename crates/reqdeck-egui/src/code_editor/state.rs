use crate::code_editor::{galley_cache::LineGalleyCache, layout::LineHeightTable};
use reqdeck_core::{
    code_editor::{
        EditCtx, EditHistory, FoldMap, FoldRegion, LineEditDelta, LineIndex, Selection,
        adjust_collapsed_lines_for_edit, clamp_to_char_boundary, collapse_all_targets,
        compute_http_json_folds,
    },
    editor::{EditorBuffer, SyntaxKind},
    highlight::http_spans_with_responses,
};
use std::{
    collections::{BTreeSet, HashMap},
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
    pub collapsed_folds: BTreeSet<usize>,
    pub folds: Vec<FoldRegion>,
    pub folds_by_open: HashMap<usize, FoldRegion>,
    pub fold_map: FoldMap,
    pending_line_edits: Vec<LineEditDelta>,
    pending_reveal_byte: Option<usize>,
    last_folds_key: Option<(u64, SyntaxKind, usize)>,
    fold_map_dirty: bool,
    folds_stale: bool,
    has_collapsible_folds: bool,
    last_buffer_rev: Option<u64>,
    last_text_hash: Option<u64>,
    cached_head_char: Option<(u64, usize, usize)>,
    pub(crate) visible_lines: Vec<usize>,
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
        self.collapsed_folds.clear();
        self.folds.clear();
        self.folds_by_open.clear();
        self.fold_map = FoldMap::empty(self.line_index.line_count());
        self.pending_line_edits.clear();
        self.pending_reveal_byte = None;
        self.last_folds_key = None;
        self.fold_map_dirty = false;
        self.folds_stale = false;
        self.has_collapsible_folds = false;
        self.ime_preedit = None;
        self.preferred_x = None;
        self.max_unwrapped_width = 0.0;
        self.height_table.clear();
        self.last_buffer_rev = Some(rev);
        self.last_text_hash = Some(text_hash);
    }

    /// Recompute foldable JSON body regions when `(buffer_rev, syntax, line_count)` changes,
    /// prune stale collapsed openers, rebuild `fold_map` when dirty, and honor any pending
    /// caret reveal request.
    pub fn sync_folds(&mut self, text: &str, buffer_rev: u64, syntax: SyntaxKind) {
        let line_count = self.line_index.line_count();
        let key = (buffer_rev, syntax, line_count);
        if self.last_folds_key != Some(key) {
            let folds = if syntax == SyntaxKind::Http {
                compute_http_json_folds(text, &self.line_index, self.cache.spans())
            } else {
                Vec::new()
            };
            self.install_folds(folds, key);
        }
        self.finish_fold_sync();
    }

    /// Mark fold regions as out of date after an in-editor buffer mutation.
    pub(crate) fn mark_folds_stale(&mut self) {
        self.folds_stale = true;
    }

    /// Bring folds up to date between two input events of the same frame, so the next edit or
    /// caret movement never reads line numbers from before the previous edit.
    ///
    /// Lexes independently of `cache`, which is only synced once per frame. Fold detection
    /// does not depend on known variables or cached responses.
    pub(crate) fn refresh_stale_folds(&mut self, buffer: &EditorBuffer) {
        if !std::mem::take(&mut self.folds_stale) {
            return;
        }
        let Some((_, syntax, _)) = self.last_folds_key else {
            return;
        };
        let text = buffer.text();
        let folds = if syntax == SyntaxKind::Http {
            let spans = http_spans_with_responses(text, None, None);
            compute_http_json_folds(text, &self.line_index, &spans)
        } else {
            Vec::new()
        };
        let key = (buffer.revision(), syntax, self.line_index.line_count());
        self.install_folds(folds, key);
        self.finish_fold_sync();
    }

    fn install_folds(&mut self, folds: Vec<FoldRegion>, key: (u64, SyntaxKind, usize)) {
        self.folds = folds;
        self.folds_by_open.clear();
        self.folds_by_open.reserve(self.folds.len());
        for &fold in &self.folds {
            self.folds_by_open.insert(fold.open_line, fold);
        }
        self.collapsed_folds
            .retain(|open| self.folds_by_open.contains_key(open));
        self.last_folds_key = Some(key);
        self.fold_map_dirty = true;
    }

    fn finish_fold_sync(&mut self) {
        if self.fold_map_dirty || self.fold_map.line_count() != self.line_index.line_count() {
            self.rebuild_fold_map();
        }
        if let Some(byte) = self.pending_reveal_byte.take() {
            self.reveal_byte(byte);
        }
    }

    fn rebuild_fold_map(&mut self) {
        self.fold_map = FoldMap::build(
            self.line_index.line_count(),
            &self.folds,
            &self.collapsed_folds,
        );
        self.has_collapsible_folds = collapse_all_targets(&self.folds)
            .into_iter()
            .any(|open| !self.collapsed_folds.contains(&open));
        self.fold_map_dirty = false;
    }

    /// Record a line-edit delta (e.g. from undo/redo) to apply against the pre-edit folds.
    pub(crate) fn record_fold_edit(&mut self, delta: LineEditDelta) {
        self.pending_line_edits.push(delta);
    }

    /// Shift or unfold `collapsed_folds` for all edits accumulated since the last sync,
    /// using the pre-edit `self.folds`.
    pub(crate) fn apply_pending_fold_edits(&mut self) {
        if self.pending_line_edits.is_empty() {
            return;
        }
        let edits = std::mem::take(&mut self.pending_line_edits);
        if self.collapsed_folds.is_empty() {
            return;
        }
        let prev = self.collapsed_folds.clone();
        for delta in edits {
            adjust_collapsed_lines_for_edit(&mut self.collapsed_folds, &self.folds, delta);
        }
        if self.collapsed_folds != prev {
            self.fold_map_dirty = true;
        }
    }

    /// Request that `byte` be unfolded into view once folds reflect the current buffer.
    pub(crate) fn request_reveal_byte(&mut self, byte: usize) {
        self.pending_reveal_byte = Some(byte);
    }

    /// Toggle the fold opening at `open_line`, returning `true` if it is now collapsed.
    pub fn toggle_fold(&mut self, open_line: usize) -> bool {
        if !self.folds_by_open.contains_key(&open_line) {
            return false;
        }
        let collapsed = if self.collapsed_folds.remove(&open_line) {
            false
        } else {
            self.collapsed_folds.insert(open_line);
            true
        };
        self.rebuild_fold_map();
        collapsed
    }

    /// Collapse the fold opening at `open_line`. Returns `true` if state changed.
    pub fn collapse_fold(&mut self, open_line: usize) -> bool {
        if !self.folds_by_open.contains_key(&open_line) {
            return false;
        }
        if self.collapsed_folds.insert(open_line) {
            self.rebuild_fold_map();
            true
        } else {
            false
        }
    }

    /// Expand the fold opening at `open_line`. Returns `true` if state changed.
    pub fn expand_fold(&mut self, open_line: usize) -> bool {
        if self.collapsed_folds.remove(&open_line) {
            self.rebuild_fold_map();
            true
        } else {
            false
        }
    }

    /// Ensure `line` is visible by unfolding any enclosing collapsed ancestor folds.
    pub fn reveal_line(&mut self, line: usize) -> bool {
        let mut changed = false;
        while let Some(opener) = self.fold_map.enclosing_collapsed_opener(line) {
            if self.collapsed_folds.remove(&opener) {
                changed = true;
                self.rebuild_fold_map();
            } else {
                break;
            }
        }
        changed
    }

    /// Ensure the line containing `byte` is visible by unfolding any enclosing collapsed folds.
    pub fn reveal_byte(&mut self, byte: usize) -> bool {
        let line = self.line_index.byte_to_line(byte);
        self.reveal_line(line)
    }

    /// Clamp caret to the end of the enclosing collapsed opener line when collapsing hides it.
    pub fn clamp_caret_out_of_fold(&mut self, text: &str) {
        let caret_line = self.line_index.byte_to_line(self.selection.head);
        if let Some(opener) = self.fold_map.enclosing_collapsed_opener(caret_line) {
            let end = self.line_index.line_content_range(text, opener).end;
            self.selection = Selection::collapsed(end);
            self.preferred_x = None;
        }
    }

    /// Returns `true` when at least one "Collapse JSON" target fold is currently expanded.
    pub fn can_collapse_all(&self) -> bool {
        self.has_collapsible_folds
    }

    /// Returns `true` when at least one fold is currently collapsed.
    pub fn can_expand_all(&self) -> bool {
        !self.collapsed_folds.is_empty()
    }

    /// Collapse nested JSON folds (or top-level folds when none are nested), matching
    /// the response viewer's "Collapse JSON" action.
    pub fn collapse_all_folds(&mut self, text: &str) {
        let targets = collapse_all_targets(&self.folds);
        if targets.is_empty() {
            return;
        }
        let mut changed = false;
        for open in targets {
            changed |= self.collapsed_folds.insert(open);
        }
        if changed {
            self.rebuild_fold_map();
            self.clamp_caret_out_of_fold(text);
        }
    }

    /// Expand every collapsed JSON fold in the active buffer.
    pub fn expand_all_folds(&mut self) {
        if self.collapsed_folds.is_empty() {
            return;
        }
        self.collapsed_folds.clear();
        self.rebuild_fold_map();
    }

    /// Record that `self` just mutated `buffer` in place so `sync_buffer` won't treat
    /// our own edit as an external mutation on the next frame.
    ///
    /// Defers full-file hashing until [`Self::snapshot_text_hash`] is called (when leaving the
    /// file) so typing never hashes the entire document on every keystroke.
    pub(crate) fn record_internal_rev(&mut self, buffer: &EditorBuffer) {
        self.last_buffer_rev = Some(buffer.revision());
        self.last_text_hash = None;
    }

    /// Snapshot the current buffer text hash so reopening the exact same file later with a
    /// fresh `EditorBuffer` preserves undo history.
    pub fn snapshot_text_hash(&mut self, text: &str) {
        if self.last_text_hash.is_none() && self.line_index.text_len() == text.len() {
            self.last_text_hash = Some(hash_text(text));
        }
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
        if self.fold_map.line_count() == self.line_index.line_count() {
            self.reveal_byte(start);
        } else {
            self.pending_reveal_byte = Some(start);
        }
    }

    /// Build an [`EditCtx`] borrowing `buffer` alongside this state's index, selection, and history.
    pub(crate) fn edit_ctx<'a>(&'a mut self, buffer: &'a mut EditorBuffer) -> EditCtx<'a> {
        EditCtx::new(
            buffer,
            &mut self.line_index,
            &mut self.selection,
            &mut self.history,
        )
        .with_line_edits(&mut self.pending_line_edits)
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
        self.apply_pending_fold_edits();
        if changed {
            self.record_internal_rev(buffer);
        }
        self.pending_reveal_byte = Some(self.selection.head);
        self.preferred_x = None;
        self.ime_preedit = None;
        self.scroll_request = Some(ScrollRequest::Center);
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_buffer_clears_height_table_on_same_line_count_external_edit() {
        let mut buf = EditorBuffer::in_memory("a.http", "short\nline\n");
        let mut state = CodeEditorState::default();
        state.sync_buffer(&buf);
        state.height_table.sync(
            buf.text(),
            &state.line_index,
            buf.revision(),
            100.0,
            20.0,
            8.0,
        );
        state.height_table.update_measured(0, 80.0);
        assert_eq!(state.height_table.line_height(0), 80.0);

        // External mutation keeping the exact same line count must clear stale wrapped heights.
        buf.edit_text(|text| {
            text.clear();
            text.push_str("a\nb\n");
        });
        state.sync_buffer(&buf);
        state.height_table.sync(
            buf.text(),
            &state.line_index,
            buf.revision(),
            100.0,
            20.0,
            8.0,
        );
        assert_eq!(state.height_table.line_height(0), 20.0);
    }
}
