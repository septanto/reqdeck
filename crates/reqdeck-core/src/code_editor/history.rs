use crate::{
    code_editor::{line_index::LineIndex, selection::Selection},
    editor::EditorBuffer,
};
use std::{collections::VecDeque, ops::Range};

/// Maximum time gap (in milliseconds) within which contiguous single-line typing
/// or single-line backspaces/deletes coalesce into one undo entry.
pub const COALESCE_WINDOW_MS: u64 = 500;

/// Default maximum number of undo entries retained in memory.
pub const DEFAULT_MAX_HISTORY_ENTRIES: usize = 500;

/// Default maximum total payload bytes retained across undo + redo stacks (4 MiB).
pub const DEFAULT_MAX_HISTORY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EditKind {
    Insert,
    DeleteBackward,
    DeleteForward,
    Replace,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EditEntry {
    /// Byte range in the pre-edit buffer that was replaced.
    pub range: Range<usize>,
    /// Exact text removed from `range`.
    pub removed: String,
    /// Exact text inserted at `range.start`.
    pub inserted: String,
    /// Selection immediately before the edit.
    pub before_sel: Selection,
    /// Selection immediately after the edit.
    pub after_sel: Selection,
    pub kind: EditKind,
    pub timestamp_ms: u64,
}

impl EditEntry {
    fn byte_weight(&self) -> usize {
        self.removed.len() + self.inserted.len()
    }
}

/// Bounded, coalescing undo/redo history for a single editor buffer.
#[derive(Clone, Debug)]
pub struct EditHistory {
    undo_stack: VecDeque<EditEntry>,
    redo_stack: Vec<EditEntry>,
    coalesce_open: bool,
    max_entries: usize,
    max_bytes: usize,
    total_bytes: usize,
}

impl Default for EditHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl EditHistory {
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_MAX_HISTORY_ENTRIES, DEFAULT_MAX_HISTORY_BYTES)
    }

    pub fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            coalesce_open: false,
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1),
            total_bytes: 0,
        }
    }

    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.coalesce_open = false;
        self.total_bytes = 0;
    }

    /// Prevent the next recorded edit from coalescing into the previous undo entry.
    pub fn break_group(&mut self) {
        self.coalesce_open = false;
    }

    /// Record a new edit, clearing any redo history and coalescing when appropriate.
    pub fn record(&mut self, entry: EditEntry) {
        for dropped in self.redo_stack.drain(..) {
            self.total_bytes = self.total_bytes.saturating_sub(dropped.byte_weight());
        }

        if self.coalesce_open && self.try_coalesce(&entry) {
            self.enforce_limits();
            return;
        }

        self.total_bytes += entry.byte_weight();
        self.coalesce_open = is_coalesceable(&entry);
        self.undo_stack.push_back(entry);
        self.enforce_limits();
    }

    /// Peek at the next edit to be undone without mutating the stack.
    pub fn peek_undo(&self) -> Option<&EditEntry> {
        self.undo_stack.back()
    }

    /// Peek at the next edit to be redone without mutating the stack.
    pub fn peek_redo(&self) -> Option<&EditEntry> {
        self.redo_stack.last()
    }

    /// Undo the latest edit, updating `buffer` and `line_index`, and returning the restored selection.
    ///
    /// Defensively verifies that the recorded post-edit range and text still match `buffer`
    /// so stale history from an external mutation can never panic or corrupt text.
    pub fn undo(
        &mut self,
        buffer: &mut EditorBuffer,
        line_index: &mut LineIndex,
    ) -> Option<Selection> {
        let entry = self.undo_stack.pop_back()?;
        self.coalesce_open = false;

        let post_end = entry.range.start.checked_add(entry.inserted.len());
        let valid = post_end.is_some_and(|end| {
            buffer
                .text()
                .get(entry.range.start..end)
                .is_some_and(|slice| slice == entry.inserted)
        });
        if !valid {
            self.clear();
            return None;
        }
        let post_range = entry.range.start..post_end.unwrap();
        buffer.replace_byte_range(post_range.clone(), &entry.removed);
        line_index.apply_edit(post_range, &entry.removed);

        let restored = entry.before_sel.clamp(buffer.text());
        self.redo_stack.push(entry);
        Some(restored)
    }

    /// Redo the most recently undone edit, updating `buffer` and `line_index`, and returning the restored selection.
    ///
    /// Defensively verifies that the recorded pre-edit range and text still match `buffer`
    /// so stale history from an external mutation can never panic or corrupt text.
    pub fn redo(
        &mut self,
        buffer: &mut EditorBuffer,
        line_index: &mut LineIndex,
    ) -> Option<Selection> {
        let entry = self.redo_stack.pop()?;
        self.coalesce_open = false;

        let valid = buffer
            .text()
            .get(entry.range.clone())
            .is_some_and(|slice| slice == entry.removed);
        if !valid {
            self.clear();
            return None;
        }
        buffer.replace_byte_range(entry.range.clone(), &entry.inserted);
        line_index.apply_edit(entry.range.clone(), &entry.inserted);

        let restored = entry.after_sel.clamp(buffer.text());
        self.undo_stack.push_back(entry);
        Some(restored)
    }

    fn try_coalesce(&mut self, next: &EditEntry) -> bool {
        if !is_coalesceable(next) {
            return false;
        }
        let Some(prev) = self.undo_stack.back_mut() else {
            return false;
        };
        if prev.kind != next.kind {
            return false;
        }
        if next.timestamp_ms.saturating_sub(prev.timestamp_ms) > COALESCE_WINDOW_MS {
            return false;
        }

        match next.kind {
            EditKind::Insert => {
                if prev.removed.is_empty()
                    && next.removed.is_empty()
                    && next.range.start == prev.range.start + prev.inserted.len()
                {
                    self.total_bytes += next.inserted.len();
                    prev.inserted.push_str(&next.inserted);
                    prev.after_sel = next.after_sel;
                    prev.timestamp_ms = next.timestamp_ms;
                    return true;
                }
            }
            EditKind::DeleteBackward => {
                if prev.inserted.is_empty()
                    && next.inserted.is_empty()
                    && next.range.end == prev.range.start
                {
                    self.total_bytes += next.removed.len();
                    prev.removed.insert_str(0, &next.removed);
                    prev.range.start = next.range.start;
                    prev.after_sel = next.after_sel;
                    prev.timestamp_ms = next.timestamp_ms;
                    return true;
                }
            }
            EditKind::DeleteForward => {
                if prev.inserted.is_empty()
                    && next.inserted.is_empty()
                    && next.range.start == prev.range.start
                {
                    self.total_bytes += next.removed.len();
                    prev.removed.push_str(&next.removed);
                    prev.range.end += next.removed.len();
                    prev.after_sel = next.after_sel;
                    prev.timestamp_ms = next.timestamp_ms;
                    return true;
                }
            }
            EditKind::Replace => {}
        }

        false
    }

    fn enforce_limits(&mut self) {
        while self.undo_stack.len() > self.max_entries
            || (self.total_bytes > self.max_bytes && self.undo_stack.len() > 1)
        {
            if let Some(evicted) = self.undo_stack.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.byte_weight());
            } else {
                break;
            }
        }
    }
}

fn is_coalesceable(entry: &EditEntry) -> bool {
    match entry.kind {
        EditKind::Insert => {
            entry.removed.is_empty() && !entry.inserted.is_empty() && !entry.inserted.contains('\n')
        }
        EditKind::DeleteBackward | EditKind::DeleteForward => {
            entry.inserted.is_empty() && !entry.removed.is_empty() && !entry.removed.contains('\n')
        }
        EditKind::Replace => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_editor::EditCtx;

    #[test]
    fn coalesces_contiguous_typing_and_deletes_within_window() {
        let mut buf = EditorBuffer::from_str_for_test("a.http", "");
        let mut idx = LineIndex::from_text(buf.text());
        let mut sel = Selection::collapsed(0);
        let mut hist = EditHistory::new();

        // Typing "abc" within 500ms coalesces into 1 entry.
        EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_text("a", 100);
        EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_text("b", 200);
        EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_text("c", 300);
        assert_eq!(buf.text(), "abc");
        assert_eq!(hist.undo_stack.len(), 1);

        // Typing after >500ms starts a new entry.
        EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_text("d", 1000);
        assert_eq!(buf.text(), "abcd");
        assert_eq!(hist.undo_stack.len(), 2);

        // Undo removes "d", second undo removes "abc".
        sel = hist.undo(&mut buf, &mut idx).unwrap();
        assert_eq!(buf.text(), "abc");
        assert_eq!(sel, Selection::collapsed(3));
        sel = hist.undo(&mut buf, &mut idx).unwrap();
        assert_eq!(buf.text(), "");
        assert_eq!(sel, Selection::collapsed(0));

        // Redo restores both groups cleanly.
        sel = hist.redo(&mut buf, &mut idx).unwrap();
        assert_eq!(buf.text(), "abc");
        assert_eq!(sel, Selection::collapsed(3));
        sel = hist.redo(&mut buf, &mut idx).unwrap();
        assert_eq!(buf.text(), "abcd");
        assert_eq!(sel, Selection::collapsed(4));

        // Contiguous backspaces coalesce.
        EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).backspace(2000);
        EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).backspace(2100);
        assert_eq!(buf.text(), "ab");
        assert_eq!(hist.undo_stack.len(), 3);
        sel = hist.undo(&mut buf, &mut idx).unwrap();
        assert_eq!(buf.text(), "abcd");
        assert_eq!(sel, Selection::collapsed(4));

        // Contiguous forward deletes coalesce.
        sel = Selection::collapsed(1);
        hist.break_group();
        EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).delete_forward(3000);
        EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).delete_forward(3100);
        assert_eq!(buf.text(), "ad");
        sel = hist.undo(&mut buf, &mut idx).unwrap();
        assert_eq!(buf.text(), "abcd");
        assert_eq!(sel, Selection::collapsed(1));
    }

    #[test]
    fn enforces_max_entries_limit() {
        let mut buf = EditorBuffer::from_str_for_test("a.http", "");
        let mut idx = LineIndex::from_text(buf.text());
        let mut sel = Selection::collapsed(0);
        let mut hist = EditHistory::with_limits(3, 1024);

        for i in 0..5 {
            hist.break_group();
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_text("x", i * 1000);
        }
        assert_eq!(hist.undo_stack.len(), 3);
    }

    #[test]
    fn stale_history_after_external_mutation_never_panics_or_corrupts() {
        // Case 1: buffer shrinks below recorded byte offset (previously panicked).
        let mut buf = EditorBuffer::from_str_for_test("a.http", "GET https://api.test/long\n");
        let mut idx = LineIndex::from_text(buf.text());
        let mut sel = Selection::collapsed(buf.text().len());
        let mut hist = EditHistory::new();
        EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_text("Y", 100);

        buf.edit_text(|t| *t = "GET /x".into());
        idx = LineIndex::from_text(buf.text());
        assert_eq!(hist.undo(&mut buf, &mut idx), None);
        assert_eq!(buf.text(), "GET /x");
        assert!(hist.undo_stack.is_empty());

        // Case 2: buffer shifts so old byte offset points at unrelated text (previously corrupted).
        let mut buf = EditorBuffer::from_str_for_test("a.http", "GET /a\nX: 1\n");
        let mut idx = LineIndex::from_text(buf.text());
        let mut sel = Selection::collapsed(buf.text().len());
        let mut hist = EditHistory::new();
        EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_text("Y", 100);

        buf.edit_text(|t| *t = "GET /longer\nX: 1\n".into());
        idx = LineIndex::from_text(buf.text());
        assert_eq!(hist.undo(&mut buf, &mut idx), None);
        assert_eq!(buf.text(), "GET /longer\nX: 1\n");
        assert!(hist.undo_stack.is_empty());
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        #[derive(Clone, Debug)]
        enum Action {
            Insert {
                anchor: usize,
                head: usize,
                text: String,
                dt: u64,
            },
            DeleteBackward {
                anchor: usize,
                head: usize,
                dt: u64,
            },
            DeleteForward {
                anchor: usize,
                head: usize,
                dt: u64,
            },
            BreakGroup,
            Undo,
            Redo,
        }

        fn action_strategy() -> impl Strategy<Value = Action> {
            prop_oneof![
                (
                    0usize..64,
                    0usize..64,
                    "[a-z \n\u{00e9}]{1,6}",
                    prop_oneof![Just(50u64), Just(600u64)]
                )
                    .prop_map(|(anchor, head, text, dt)| Action::Insert {
                        anchor,
                        head,
                        text,
                        dt,
                    }),
                (
                    0usize..64,
                    0usize..64,
                    prop_oneof![Just(50u64), Just(600u64)]
                )
                    .prop_map(|(anchor, head, dt)| Action::DeleteBackward {
                        anchor,
                        head,
                        dt
                    }),
                (
                    0usize..64,
                    0usize..64,
                    prop_oneof![Just(50u64), Just(600u64)]
                )
                    .prop_map(|(anchor, head, dt)| Action::DeleteForward {
                        anchor,
                        head,
                        dt
                    }),
                Just(Action::BreakGroup),
                Just(Action::Undo),
                Just(Action::Redo),
            ]
        }

        proptest! {
            #[test]
            fn history_undo_redo_and_limits_hold_across_arbitrary_sequences(
                initial in "[a-z \n\u{00e9}]{0,24}",
                max_entries in 1usize..8,
                max_bytes in 8usize..96,
                actions in prop::collection::vec(action_strategy(), 1..25),
            ) {
                let mut buf = EditorBuffer::from_str_for_test("a.http", initial);
                let mut idx = LineIndex::from_text(buf.text());
                let mut sel = Selection::collapsed(0);
                let mut hist = EditHistory::with_limits(max_entries, max_bytes);
                let mut now = 0u64;

                for action in actions {
                    match action {
                        Action::Insert { anchor, head, text, dt } => {
                            now += dt;
                            sel = Selection::new(anchor, head).clamp(buf.text());
                            if EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_text(&text, now) {
                                prop_assert!(hist.redo_stack.is_empty());
                            }
                        }
                        Action::DeleteBackward { anchor, head, dt } => {
                            now += dt;
                            sel = Selection::new(anchor, head).clamp(buf.text());
                            if EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).backspace(now) {
                                prop_assert!(hist.redo_stack.is_empty());
                            }
                        }
                        Action::DeleteForward { anchor, head, dt } => {
                            now += dt;
                            sel = Selection::new(anchor, head).clamp(buf.text());
                            if EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).delete_forward(now) {
                                prop_assert!(hist.redo_stack.is_empty());
                            }
                        }
                        Action::BreakGroup => hist.break_group(),
                        Action::Undo => {
                            let before_text = buf.text().to_owned();
                            if let Some(restored) = hist.undo(&mut buf, &mut idx) {
                                sel = restored;
                                // Immediately redoing must restore the exact text before undo.
                                let after_undo = buf.text().to_owned();
                                let redone = hist.redo(&mut buf, &mut idx);
                                prop_assert!(redone.is_some());
                                prop_assert_eq!(buf.text(), before_text.as_str());
                                // Undo again to leave state at the post-undo point.
                                let undone = hist.undo(&mut buf, &mut idx);
                                prop_assert!(undone.is_some());
                                prop_assert_eq!(buf.text(), after_undo.as_str());
                            }
                        }
                        Action::Redo => {
                            if let Some(restored) = hist.redo(&mut buf, &mut idx) {
                                sel = restored;
                            }
                        }
                    }

                    prop_assert!(hist.undo_stack.len() <= max_entries);
                    let actual_bytes: usize = hist
                        .undo_stack
                        .iter()
                        .chain(hist.redo_stack.iter())
                        .map(EditEntry::byte_weight)
                        .sum();
                    prop_assert_eq!(hist.total_bytes, actual_bytes);
                    if hist.undo_stack.len() > 1 {
                        prop_assert!(hist.total_bytes <= max_bytes);
                    }
                    prop_assert_eq!(&idx, &LineIndex::from_text(buf.text()));
                    prop_assert!(sel.anchor <= buf.text().len() && sel.head <= buf.text().len());
                    prop_assert!(buf.text().is_char_boundary(sel.anchor));
                    prop_assert!(buf.text().is_char_boundary(sel.head));
                }
            }
        }
    }
}
