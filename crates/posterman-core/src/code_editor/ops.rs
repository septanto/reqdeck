use crate::{
    code_editor::{
        history::{EditEntry, EditHistory, EditKind},
        line_index::{LineIndex, clamp_to_char_boundary, next_char_boundary, prev_char_boundary},
        selection::{Selection, next_word_boundary, prev_word_boundary},
    },
    editor::EditorBuffer,
};
use std::{borrow::Cow, ops::Range};

/// Normalize `\r\n` and bare `\r` into `\n` for insertion into [`EditorBuffer`].
pub fn normalize_newlines(text: &str) -> Cow<'_, str> {
    if !text.contains('\r') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    Cow::Owned(out)
}

/// Return the currently selected UTF-8 slice in `buffer`.
pub fn selected_text(buffer: &EditorBuffer, selection: Selection) -> &str {
    let sel = selection.clamp(buffer.text());
    &buffer.text()[sel.range()]
}

/// Core mutation primitive: replace `range` with `replacement`, update `line_index`,
/// set `selection` to `after_sel`, and record an undo entry.
#[allow(clippy::too_many_arguments)]
pub fn apply_replace(
    buffer: &mut EditorBuffer,
    line_index: &mut LineIndex,
    selection: &mut Selection,
    history: &mut EditHistory,
    range: Range<usize>,
    replacement: &str,
    after_sel: Selection,
    kind: EditKind,
    timestamp_ms: u64,
) -> bool {
    let before_sel = selection.clamp(buffer.text());
    let start = clamp_to_char_boundary(buffer.text(), range.start);
    let end = clamp_to_char_boundary(buffer.text(), range.end.max(start));
    let clamped = start..end;

    if &buffer.text()[clamped.clone()] == replacement {
        *selection = after_sel.clamp(buffer.text());
        return false;
    }

    let removed = buffer.text()[clamped.clone()].to_owned();
    let changed = buffer.replace_byte_range(clamped.clone(), replacement);
    debug_assert!(changed);
    line_index.apply_edit(clamped.clone(), replacement);

    let after_clamped = after_sel.clamp(buffer.text());
    *selection = after_clamped;

    history.record(EditEntry {
        range: clamped,
        removed,
        inserted: replacement.to_owned(),
        before_sel,
        after_sel: after_clamped,
        kind,
        timestamp_ms,
    });
    true
}

/// Insert typed text at the current selection (replacing any selected text).
pub fn insert_text(
    buffer: &mut EditorBuffer,
    line_index: &mut LineIndex,
    selection: &mut Selection,
    history: &mut EditHistory,
    text: &str,
    timestamp_ms: u64,
) -> bool {
    if text.is_empty() {
        return false;
    }
    let normalized = normalize_newlines(text);
    let sel = selection.clamp(buffer.text());
    let range = sel.range();
    let kind = if range.is_empty() && !normalized.contains('\n') {
        EditKind::Insert
    } else {
        EditKind::Replace
    };
    let caret_after = range.start + normalized.len();
    apply_replace(
        buffer,
        line_index,
        selection,
        history,
        range,
        &normalized,
        Selection::collapsed(caret_after),
        kind,
        timestamp_ms,
    )
}

/// Insert a newline at the current selection and break undo coalescing.
pub fn insert_newline(
    buffer: &mut EditorBuffer,
    line_index: &mut LineIndex,
    selection: &mut Selection,
    history: &mut EditHistory,
    timestamp_ms: u64,
) -> bool {
    history.break_group();
    let sel = selection.clamp(buffer.text());
    let range = sel.range();
    let caret_after = range.start + 1;
    apply_replace(
        buffer,
        line_index,
        selection,
        history,
        range,
        "\n",
        Selection::collapsed(caret_after),
        EditKind::Replace,
        timestamp_ms,
    )
}

/// Delete the current selection, or the single UTF-8 char before the caret.
pub fn backspace(
    buffer: &mut EditorBuffer,
    line_index: &mut LineIndex,
    selection: &mut Selection,
    history: &mut EditHistory,
    timestamp_ms: u64,
) -> bool {
    let sel = selection.clamp(buffer.text());
    let (range, kind) = if !sel.is_empty() {
        (sel.range(), EditKind::Replace)
    } else {
        if sel.head == 0 {
            return false;
        }
        let prev = prev_char_boundary(buffer.text(), sel.head);
        (prev..sel.head, EditKind::DeleteBackward)
    };
    let caret_after = range.start;
    apply_replace(
        buffer,
        line_index,
        selection,
        history,
        range,
        "",
        Selection::collapsed(caret_after),
        kind,
        timestamp_ms,
    )
}

/// Delete the current selection, or the single UTF-8 char after the caret.
pub fn delete_forward(
    buffer: &mut EditorBuffer,
    line_index: &mut LineIndex,
    selection: &mut Selection,
    history: &mut EditHistory,
    timestamp_ms: u64,
) -> bool {
    let sel = selection.clamp(buffer.text());
    let (range, kind) = if !sel.is_empty() {
        (sel.range(), EditKind::Replace)
    } else {
        if sel.head >= buffer.text().len() {
            return false;
        }
        let next = next_char_boundary(buffer.text(), sel.head);
        (sel.head..next, EditKind::DeleteForward)
    };
    let caret_after = range.start;
    apply_replace(
        buffer,
        line_index,
        selection,
        history,
        range,
        "",
        Selection::collapsed(caret_after),
        kind,
        timestamp_ms,
    )
}

/// Delete the current selection, or from the previous word boundary to the caret.
pub fn delete_word_backward(
    buffer: &mut EditorBuffer,
    line_index: &mut LineIndex,
    selection: &mut Selection,
    history: &mut EditHistory,
    timestamp_ms: u64,
) -> bool {
    let sel = selection.clamp(buffer.text());
    let range = if !sel.is_empty() {
        sel.range()
    } else {
        if sel.head == 0 {
            return false;
        }
        let prev = prev_word_boundary(buffer.text(), sel.head);
        prev..sel.head
    };
    let caret_after = range.start;
    apply_replace(
        buffer,
        line_index,
        selection,
        history,
        range,
        "",
        Selection::collapsed(caret_after),
        EditKind::Replace,
        timestamp_ms,
    )
}

/// Delete the current selection, or from the caret to the next word boundary.
pub fn delete_word_forward(
    buffer: &mut EditorBuffer,
    line_index: &mut LineIndex,
    selection: &mut Selection,
    history: &mut EditHistory,
    timestamp_ms: u64,
) -> bool {
    let sel = selection.clamp(buffer.text());
    let range = if !sel.is_empty() {
        sel.range()
    } else {
        if sel.head >= buffer.text().len() {
            return false;
        }
        let next = next_word_boundary(buffer.text(), sel.head);
        sel.head..next
    };
    let caret_after = range.start;
    apply_replace(
        buffer,
        line_index,
        selection,
        history,
        range,
        "",
        Selection::collapsed(caret_after),
        EditKind::Replace,
        timestamp_ms,
    )
}

/// Delete all logical lines touched by `selection` (including trailing `\n` or preceding `\n` on last line).
pub fn delete_line(
    buffer: &mut EditorBuffer,
    line_index: &mut LineIndex,
    selection: &mut Selection,
    history: &mut EditHistory,
    timestamp_ms: u64,
) -> bool {
    if buffer.text().is_empty() {
        return false;
    }
    let sel = selection.clamp(buffer.text());
    let start_line = line_index.byte_to_line(sel.start());
    let end_line = line_index.byte_to_line(sel.end());
    let mut start = line_index.line_byte_range(start_line).start;
    let end = line_index.line_byte_range(end_line).end;

    // If deleting the last line and it has no trailing newline, also remove the preceding `\n`.
    if end == buffer.text().len() && start > 0 && buffer.text().as_bytes()[start - 1] == b'\n' {
        start -= 1;
    }

    apply_replace(
        buffer,
        line_index,
        selection,
        history,
        start..end,
        "",
        Selection::collapsed(start),
        EditKind::Replace,
        timestamp_ms,
    )
}

/// Paste clipboard text at the current selection (always a standalone undo group).
pub fn paste(
    buffer: &mut EditorBuffer,
    line_index: &mut LineIndex,
    selection: &mut Selection,
    history: &mut EditHistory,
    text: &str,
    timestamp_ms: u64,
) -> bool {
    if text.is_empty() {
        return false;
    }
    history.break_group();
    let normalized = normalize_newlines(text);
    let sel = selection.clamp(buffer.text());
    let range = sel.range();
    let caret_after = range.start + normalized.len();
    apply_replace(
        buffer,
        line_index,
        selection,
        history,
        range,
        &normalized,
        Selection::collapsed(caret_after),
        EditKind::Replace,
        timestamp_ms,
    )
}

/// Cut the current selection, returning the removed text if the selection was non-empty.
pub fn cut(
    buffer: &mut EditorBuffer,
    line_index: &mut LineIndex,
    selection: &mut Selection,
    history: &mut EditHistory,
    timestamp_ms: u64,
) -> Option<String> {
    let sel = selection.clamp(buffer.text());
    if sel.is_empty() {
        return None;
    }
    let removed = buffer.text()[sel.range()].to_owned();
    history.break_group();
    apply_replace(
        buffer,
        line_index,
        selection,
        history,
        sel.range(),
        "",
        Selection::collapsed(sel.start()),
        EditKind::Replace,
        timestamp_ms,
    );
    Some(removed)
}

/// Replace an arbitrary byte range with `replacement` and set `new_selection`
/// as a single non-coalescing undo group (used for snippet insertion and programmatic edits).
#[allow(clippy::too_many_arguments)]
pub fn replace_range_with_selection(
    buffer: &mut EditorBuffer,
    line_index: &mut LineIndex,
    selection: &mut Selection,
    history: &mut EditHistory,
    range: Range<usize>,
    replacement: &str,
    new_selection: Selection,
    timestamp_ms: u64,
) -> bool {
    history.break_group();
    let normalized = normalize_newlines(replacement);
    apply_replace(
        buffer,
        line_index,
        selection,
        history,
        range,
        &normalized,
        new_selection,
        EditKind::Replace,
        timestamp_ms,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    #[test]
    fn normalize_newlines_handles_crlf_cr_and_lf() {
        assert!(matches!(normalize_newlines("a\nb"), Cow::Borrowed("a\nb")));
        assert_eq!(normalize_newlines("a\r\nb\rc\r\n"), "a\nb\nc\n");
    }

    #[test]
    fn editing_ops_keep_buffer_and_line_index_in_sync() {
        let mut buf = EditorBuffer::from_str_for_test("test.http", "hello world\nsecond line");
        let mut idx = LineIndex::from_text(buf.text());
        let mut sel = Selection::collapsed(5);
        let mut hist = EditHistory::new();

        assert!(insert_text(
            &mut buf, &mut idx, &mut sel, &mut hist, " 🚀", 10
        ));
        assert_eq!(buf.text(), "hello 🚀 world\nsecond line");
        assert_eq!(idx, LineIndex::from_text(buf.text()));

        // Delete word backward removes "🚀"
        assert!(delete_word_backward(
            &mut buf, &mut idx, &mut sel, &mut hist, 20
        ));
        assert_eq!(buf.text(), "hello  world\nsecond line");
        assert_eq!(idx, LineIndex::from_text(buf.text()));

        // Delete word forward removes " world"
        assert!(delete_word_forward(
            &mut buf, &mut idx, &mut sel, &mut hist, 30
        ));
        assert_eq!(buf.text(), "hello \nsecond line");
        assert_eq!(idx, LineIndex::from_text(buf.text()));

        // Cut & paste
        sel = Selection::new(0, 5);
        let cut_str = cut(&mut buf, &mut idx, &mut sel, &mut hist, 40).unwrap();
        assert_eq!(cut_str, "hello");
        assert_eq!(buf.text(), " \nsecond line");

        sel = Selection::collapsed(buf.text().len());
        assert!(paste(
            &mut buf,
            &mut idx,
            &mut sel,
            &mut hist,
            "\r\nthird",
            50
        ));
        assert_eq!(buf.text(), " \nsecond line\nthird");
        assert_eq!(idx, LineIndex::from_text(buf.text()));

        // Delete last line removes preceding newline too.
        assert!(delete_line(&mut buf, &mut idx, &mut sel, &mut hist, 60));
        assert_eq!(buf.text(), " \nsecond line");
        assert_eq!(idx, LineIndex::from_text(buf.text()));

        // Snippet-style replace_range_with_selection
        let end = buf.text().len();
        assert!(replace_range_with_selection(
            &mut buf,
            &mut idx,
            &mut sel,
            &mut hist,
            end..end,
            "\nvars.get(\"token\")",
            Selection::new(end + 11, end + 16),
            70,
        ));
        assert_eq!(selected_text(&buf, sel), "token");
        assert_eq!(idx, LineIndex::from_text(buf.text()));

        // Undo everything back to original
        while let Some(restored) = hist.undo(&mut buf, &mut idx) {
            sel = restored;
            assert_eq!(idx, LineIndex::from_text(buf.text()));
        }
        assert_eq!(sel, Selection::collapsed(5));
        assert_eq!(buf.text(), "hello world\nsecond line");
        assert!(!buf.is_dirty());
    }

    #[test]
    fn edits_and_undo_preserve_bom_and_crlf_on_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bom.http");
        fs::write(&path, "\u{feff}GET /old\r\nX-Test: 1\r\n").unwrap();

        let mut buf = EditorBuffer::load(dir.path(), Path::new("bom.http")).unwrap();
        let mut idx = LineIndex::from_text(buf.text());
        let mut sel = Selection::new(5, 8); // "old"
        let mut hist = EditHistory::new();

        assert!(insert_text(
            &mut buf, &mut idx, &mut sel, &mut hist, "new", 10
        ));
        assert!(buf.is_dirty());
        assert!(buf.save(dir.path()).unwrap());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "\u{feff}GET /new\r\nX-Test: 1\r\n"
        );
    }
}
