use crate::{
    code_editor::{
        LineEditDelta,
        history::{EditEntry, EditHistory, EditKind},
        line_index::{LineIndex, clamp_to_char_boundary, next_char_boundary, prev_char_boundary},
        selection::{Selection, next_word_boundary, prev_word_boundary},
    },
    editor::{EditorBuffer, SyntaxKind},
};
use std::{borrow::Cow, ops::Range};

const INDENT_WIDTH: usize = 2;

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

/// Result of attempting an auto-close, wrap, or overtype pair action for a single typed character.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PairAction {
    /// Character was not handled as a pair/overtype action; fall back to normal `insert_text`.
    NotHandled,
    /// Buffer was mutated (pair inserted or selection wrapped).
    Mutated,
    /// Caret skipped over an existing closing delimiter without mutating the buffer.
    SkippedOver,
}

/// Language-specific delimiter pairing rules for [`EditCtx::insert_pair_or_overtype`] and
/// [`EditCtx::backspace_pair`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PairPolicy {
    /// JavaScript delimiters: `()`, `{}`, `[]`, `""`, `''`, `` `` ``.
    Js,
    /// `.http` raw mode: `{{|}}` template braces everywhere, plus JSON delimiters (`{}`, `[]`,
    /// `""`) when `in_json_body` is `true`.
    Http { in_json_body: bool },
}

/// Mutable bundle of buffer, line index, selection, and undo history for code-editor operations.
pub struct EditCtx<'a> {
    buffer: &'a mut EditorBuffer,
    line_index: &'a mut LineIndex,
    selection: &'a mut Selection,
    history: &'a mut EditHistory,
    line_edits: Option<&'a mut Vec<LineEditDelta>>,
}

impl<'a> EditCtx<'a> {
    pub fn new(
        buffer: &'a mut EditorBuffer,
        line_index: &'a mut LineIndex,
        selection: &'a mut Selection,
        history: &'a mut EditHistory,
    ) -> Self {
        Self {
            buffer,
            line_index,
            selection,
            history,
            line_edits: None,
        }
    }

    /// Attach a sink that receives a [`LineEditDelta`] for every mutation applied by this context.
    pub fn with_line_edits(mut self, out: &'a mut Vec<LineEditDelta>) -> Self {
        self.line_edits = Some(out);
        self
    }

    /// Core mutation primitive: replace `range` with `replacement`, update `line_index`,
    /// set `selection` to `after_sel`, and record an undo entry.
    pub fn apply_replace(
        &mut self,
        range: Range<usize>,
        replacement: &str,
        after_sel: Selection,
        kind: EditKind,
        timestamp_ms: u64,
    ) -> bool {
        let before_sel = self.selection.clamp(self.buffer.text());
        let start = clamp_to_char_boundary(self.buffer.text(), range.start);
        let end = clamp_to_char_boundary(self.buffer.text(), range.end.max(start));
        let clamped = start..end;

        if &self.buffer.text()[clamped.clone()] == replacement {
            *self.selection = after_sel.clamp(self.buffer.text());
            return false;
        }

        let removed = self.buffer.text()[clamped.clone()].to_owned();
        if let Some(sink) = self.line_edits.as_deref_mut() {
            sink.push(LineEditDelta::from_edit(
                self.line_index,
                clamped.clone(),
                replacement,
            ));
        }
        let changed = self.buffer.replace_byte_range(clamped.clone(), replacement);
        debug_assert!(changed);
        self.line_index.apply_edit(clamped.clone(), replacement);

        let after_clamped = after_sel.clamp(self.buffer.text());
        *self.selection = after_clamped;

        self.history.record(EditEntry {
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
    pub fn insert_text(&mut self, text: &str, timestamp_ms: u64) -> bool {
        if text.is_empty() {
            return false;
        }
        let normalized = normalize_newlines(text);
        let sel = self.selection.clamp(self.buffer.text());
        let range = sel.range();
        let kind = if range.is_empty() && !normalized.contains('\n') {
            EditKind::Insert
        } else {
            EditKind::Replace
        };
        let caret_after = range.start + normalized.len();
        self.apply_replace(
            range,
            &normalized,
            Selection::collapsed(caret_after),
            kind,
            timestamp_ms,
        )
    }

    fn delete_or_selection(
        &mut self,
        collapsed_kind: EditKind,
        timestamp_ms: u64,
        collapsed_range: impl FnOnce(&str, usize) -> Option<Range<usize>>,
    ) -> bool {
        let text = self.buffer.text();
        let sel = self.selection.clamp(text);
        let (range, kind) = if !sel.is_empty() {
            (sel.range(), EditKind::Replace)
        } else {
            let Some(range) = collapsed_range(text, sel.head) else {
                return false;
            };
            (range, collapsed_kind)
        };
        let caret_after = range.start;
        self.apply_replace(
            range,
            "",
            Selection::collapsed(caret_after),
            kind,
            timestamp_ms,
        )
    }

    /// Delete the current selection, or the single UTF-8 char before the caret.
    pub fn backspace(&mut self, timestamp_ms: u64) -> bool {
        self.delete_or_selection(EditKind::DeleteBackward, timestamp_ms, |text, head| {
            (head > 0).then(|| prev_char_boundary(text, head)..head)
        })
    }

    /// Delete the current selection, or the single UTF-8 char after the caret.
    pub fn delete_forward(&mut self, timestamp_ms: u64) -> bool {
        self.delete_or_selection(EditKind::DeleteForward, timestamp_ms, |text, head| {
            (head < text.len()).then(|| head..next_char_boundary(text, head))
        })
    }

    /// Delete the current selection, or from the previous word boundary to the caret.
    pub fn delete_word_backward(&mut self, timestamp_ms: u64) -> bool {
        self.delete_or_selection(EditKind::Replace, timestamp_ms, |text, head| {
            (head > 0).then(|| prev_word_boundary(text, head)..head)
        })
    }

    /// Delete the current selection, or from the caret to the next word boundary.
    pub fn delete_word_forward(&mut self, timestamp_ms: u64) -> bool {
        self.delete_or_selection(EditKind::Replace, timestamp_ms, |text, head| {
            (head < text.len()).then(|| head..next_word_boundary(text, head))
        })
    }

    /// Delete all logical lines touched by `selection` (including trailing `\n` or preceding `\n` on last line).
    pub fn delete_line(&mut self, timestamp_ms: u64) -> bool {
        if self.buffer.text().is_empty() {
            return false;
        }
        let sel = self.selection.clamp(self.buffer.text());
        let start_line = self.line_index.byte_to_line(sel.start());
        let end_line = self.line_index.byte_to_line(sel.end());
        let mut start = self.line_index.line_byte_range(start_line).start;
        let end = self.line_index.line_byte_range(end_line).end;

        // If deleting the last line and it has no trailing newline, also remove the preceding `\n`.
        if end == self.buffer.text().len()
            && start > 0
            && self.buffer.text().as_bytes()[start - 1] == b'\n'
        {
            start -= 1;
        }

        self.apply_replace(
            start..end,
            "",
            Selection::collapsed(start),
            EditKind::Replace,
            timestamp_ms,
        )
    }

    /// Paste clipboard text at the current selection (always a standalone undo group).
    pub fn paste(&mut self, text: &str, timestamp_ms: u64) -> bool {
        if text.is_empty() {
            return false;
        }
        self.history.break_group();
        let normalized = normalize_newlines(text);
        let sel = self.selection.clamp(self.buffer.text());
        let range = sel.range();
        let caret_after = range.start + normalized.len();
        self.apply_replace(
            range,
            &normalized,
            Selection::collapsed(caret_after),
            EditKind::Replace,
            timestamp_ms,
        )
    }

    /// Cut the current selection, returning the removed text if the selection was non-empty.
    pub fn cut(&mut self, timestamp_ms: u64) -> Option<String> {
        let sel = self.selection.clamp(self.buffer.text());
        if sel.is_empty() {
            return None;
        }
        let removed = self.buffer.text()[sel.range()].to_owned();
        self.history.break_group();
        self.apply_replace(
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
    pub fn replace_range_with_selection(
        &mut self,
        range: Range<usize>,
        replacement: &str,
        new_selection: Selection,
        timestamp_ms: u64,
    ) -> bool {
        self.history.break_group();
        let normalized = normalize_newlines(replacement);
        self.apply_replace(
            range,
            &normalized,
            new_selection,
            EditKind::Replace,
            timestamp_ms,
        )
    }

    /// Insert a newline at the current selection with auto-indentation and smart brace splitting.
    ///
    /// - Preserves leading whitespace of the current line up to the caret.
    /// - Increases indentation by 2 spaces when the trimmed prefix before the caret ends with `{`, `(`, or `[`.
    /// - When the caret is strictly between a matching empty pair (`{}`, `()`, `[]`), expands into
    ///   three lines with the caret indented on the middle line and the closer aligned below.
    pub fn insert_newline_auto_indent(&mut self, timestamp_ms: u64) -> bool {
        self.history.break_group();
        let text = self.buffer.text();
        let sel = self.selection.clamp(text);
        let range = sel.range();

        let line = self.line_index.byte_to_line(range.start);
        let line_start = self.line_index.line_start(line).unwrap_or(0);
        let before_cursor = &text[line_start..range.start];
        let base_indent = leading_whitespace(before_cursor);
        let opens_block = before_cursor
            .trim_end()
            .as_bytes()
            .last()
            .is_some_and(|&b| matches!(b, b'{' | b'(' | b'['));

        let is_brace_split = sel.is_empty()
            && matches!(
                (
                    text.as_bytes()[..range.start].last().copied(),
                    text.as_bytes().get(range.end).copied(),
                ),
                (Some(b'{'), Some(b'}')) | (Some(b'('), Some(b')')) | (Some(b'['), Some(b']'))
            );

        let (replacement, caret_after) = if is_brace_split {
            let mut s = String::with_capacity(base_indent.len() * 2 + INDENT_WIDTH + 2);
            s.push('\n');
            s.push_str(base_indent);
            for _ in 0..INDENT_WIDTH {
                s.push(' ');
            }
            let caret = range.start + s.len();
            s.push('\n');
            s.push_str(base_indent);
            (s, caret)
        } else {
            let mut s = String::with_capacity(base_indent.len() + INDENT_WIDTH + 1);
            s.push('\n');
            s.push_str(base_indent);
            if opens_block {
                for _ in 0..INDENT_WIDTH {
                    s.push(' ');
                }
            }
            let caret = range.start + s.len();
            (s, caret)
        };

        self.apply_replace(
            range,
            &replacement,
            Selection::collapsed(caret_after),
            EditKind::Replace,
            timestamp_ms,
        )
    }

    /// Transform every line touched by `selection`, tracking anchor/head deltas automatically.
    ///
    /// `transform(line_text, &mut replacement)` appends the transformed line into `replacement`
    /// and returns `Some((local_col, removed_len, inserted_len))` when the line was modified.
    fn transform_touched_lines(
        &mut self,
        extra_cap_per_line: usize,
        timestamp_ms: u64,
        mut transform: impl FnMut(&str, &mut String) -> Option<(usize, usize, usize)>,
    ) -> bool {
        let text = self.buffer.text();
        let sel = self.selection.clamp(text);
        let (start_line, end_line) = touched_line_bounds(self.line_index, sel);
        let block_start = self.line_index.line_start(start_line).unwrap_or(0);
        let block_end = self.line_index.line_content_range(text, end_line).end;

        let mut replacement = String::with_capacity(
            block_end - block_start + (end_line - start_line + 1) * extra_cap_per_line,
        );
        let mut anchor_delta: isize = 0;
        let mut head_delta: isize = 0;
        let mut any_changed = false;

        for line in start_line..=end_line {
            if line > start_line {
                replacement.push('\n');
            }
            let content_range = self.line_index.line_content_range(text, line);
            let line_text = &text[content_range.clone()];
            if let Some((local_col, removed_len, inserted_len)) =
                transform(line_text, &mut replacement)
            {
                let edit_pos = content_range.start + local_col;
                accumulate_offset_delta(
                    sel.anchor,
                    &mut anchor_delta,
                    edit_pos,
                    removed_len,
                    inserted_len,
                );
                accumulate_offset_delta(
                    sel.head,
                    &mut head_delta,
                    edit_pos,
                    removed_len,
                    inserted_len,
                );
                any_changed = true;
            }
        }

        if !any_changed {
            return false;
        }

        let new_sel = Selection::new(
            (sel.anchor as isize + anchor_delta).max(0) as usize,
            (sel.head as isize + head_delta).max(0) as usize,
        );
        self.history.break_group();
        self.apply_replace(
            block_start..block_end,
            &replacement,
            new_sel,
            EditKind::Replace,
            timestamp_ms,
        )
    }

    /// Indent at the current caret (spaces to next 2-space tab stop) or prepend 2 spaces
    /// to every non-empty line touched by a non-empty selection.
    pub fn indent_selection(&mut self, timestamp_ms: u64) -> bool {
        let text = self.buffer.text();
        let sel = self.selection.clamp(text);
        if sel.is_empty() {
            let (_, char_col) = self.line_index.byte_to_line_col(text, sel.head);
            let spaces = INDENT_WIDTH - (char_col % INDENT_WIDTH);
            return self.insert_text(&"  "[..spaces], timestamp_ms);
        }

        self.transform_touched_lines(INDENT_WIDTH, timestamp_ms, |line_text, out| {
            if line_text.is_empty() {
                return None;
            }
            out.push_str("  ");
            out.push_str(line_text);
            Some((0, 0, INDENT_WIDTH))
        })
    }

    /// Remove up to 2 leading spaces (or 1 leading `\t`) from each line touched by `selection`.
    pub fn outdent_selection(&mut self, timestamp_ms: u64) -> bool {
        self.transform_touched_lines(0, timestamp_ms, |line_text, out| {
            let remove_len = if line_text.starts_with('\t') {
                1
            } else {
                line_text
                    .bytes()
                    .take(INDENT_WIDTH)
                    .take_while(|&b| b == b' ')
                    .count()
            };
            out.push_str(&line_text[remove_len..]);
            (remove_len > 0).then_some((0, remove_len, 0))
        })
    }

    /// Toggle line comments (`// ` for JS, `# ` for HTTP/Env, disabled for Plain) across all
    /// lines touched by `selection`. Preserves `.http` `###` request separators untouched.
    pub fn toggle_line_comment(&mut self, syntax: SyntaxKind, timestamp_ms: u64) -> bool {
        let Some(token) = comment_token_for_syntax(syntax) else {
            return false;
        };
        let text = self.buffer.text();
        let sel = self.selection.clamp(text);
        let (start_line, end_line) = touched_line_bounds(self.line_index, sel);

        let mut non_empty_count = 0usize;
        let mut all_commented = true;
        let mut min_indent = usize::MAX;
        let mut any_separator = false;

        for line in start_line..=end_line {
            let content_range = self.line_index.line_content_range(text, line);
            let line_text = &text[content_range];
            if line_text.trim().is_empty() {
                continue;
            }
            if is_http_separator(syntax, line_text) {
                any_separator = true;
                continue;
            }
            non_empty_count += 1;
            let ws = leading_whitespace(line_text).len();
            min_indent = min_indent.min(ws);
            if !line_text[ws..].starts_with(token) {
                all_commented = false;
            }
        }

        if non_empty_count == 0 && any_separator {
            return false;
        }

        let prefix_with_space = format!("{token} ");
        let indent = if min_indent == usize::MAX {
            0
        } else {
            min_indent
        };

        self.transform_touched_lines(prefix_with_space.len(), timestamp_ms, |line_text, out| {
            if non_empty_count == 0 {
                // All touched lines are blank/whitespace: comment them at their start.
                out.push_str(&prefix_with_space);
                out.push_str(line_text);
                return Some((0, 0, prefix_with_space.len()));
            }
            if line_text.trim().is_empty() || is_http_separator(syntax, line_text) {
                out.push_str(line_text);
                return None;
            }
            if all_commented {
                let ws = leading_whitespace(line_text).len();
                let rest = &line_text[ws..];
                let remove_len = if rest[token.len()..].starts_with(' ') {
                    token.len() + 1
                } else {
                    token.len()
                };
                out.push_str(&line_text[..ws]);
                out.push_str(&rest[remove_len..]);
                Some((ws, remove_len, 0))
            } else {
                let insert_col = indent.min(line_text.len());
                out.push_str(&line_text[..insert_col]);
                out.push_str(&prefix_with_space);
                out.push_str(&line_text[insert_col..]);
                Some((insert_col, 0, prefix_with_space.len()))
            }
        })
    }

    fn wrap_selection(&mut self, sel: Selection, open: char, close: char, timestamp_ms: u64) {
        let range = sel.range();
        let selected = &self.buffer.text()[range.clone()];
        let mut wrapped = String::with_capacity(selected.len() + 2);
        wrapped.push(open);
        wrapped.push_str(selected);
        wrapped.push(close);
        let new_start = range.start + open.len_utf8();
        let new_end = new_start + selected.len();
        let new_sel = if sel.anchor <= sel.head {
            Selection::new(new_start, new_end)
        } else {
            Selection::new(new_end, new_start)
        };
        self.history.break_group();
        self.apply_replace(range, &wrapped, new_sel, EditKind::Replace, timestamp_ms);
    }

    fn insert_ascii_pair(&mut self, pos: usize, open: char, close: char, timestamp_ms: u64) {
        let pair = [open as u8, close as u8];
        let pair_str = std::str::from_utf8(&pair).unwrap();
        self.history.break_group();
        self.apply_replace(
            pos..pos,
            pair_str,
            Selection::collapsed(pos + 1),
            EditKind::Replace,
            timestamp_ms,
        );
    }

    /// Handle auto-closing, selection wrapping, and overtype skipping for pair delimiters
    /// according to `policy`.
    pub fn insert_pair_or_overtype(
        &mut self,
        policy: PairPolicy,
        ch: char,
        timestamp_ms: u64,
    ) -> PairAction {
        let text = self.buffer.text();
        let sel = self.selection.clamp(text);

        // 1. Non-empty selection + opening delimiter: wrap selection.
        if !sel.is_empty() {
            let Some(close) = policy.matching_closer(ch) else {
                return PairAction::NotHandled;
            };
            self.wrap_selection(sel, ch, close, timestamp_ms);
            return PairAction::Mutated;
        }

        let pos = sel.head;
        let bytes = text.as_bytes();
        let next_byte = bytes.get(pos).copied();

        // 2. `.http` double-brace template auto-close (`{{|}}`), everywhere in `.http`.
        if matches!(policy, PairPolicy::Http { .. })
            && ch == '{'
            && pos.checked_sub(1).map(|i| bytes[i]) == Some(b'{')
        {
            let inserted = if next_byte == Some(b'}') {
                // Caret is already between `{|}` (e.g. inside JSON body): insert `{}` -> `{{|}}`.
                Some("{}")
            } else if allows_auto_close_before(next_byte) || matches!(next_byte, Some(b'/' | b'"'))
            {
                Some("{}}")
            } else {
                None
            };
            if let Some(inserted) = inserted {
                self.history.break_group();
                self.apply_replace(
                    pos..pos,
                    inserted,
                    Selection::collapsed(pos + 1),
                    EditKind::Replace,
                    timestamp_ms,
                );
                return PairAction::Mutated;
            }
        }

        // 3. Overtype: typing a closing delimiter when the next char already matches it skips
        // over, unless typing an escaped quote (odd number of preceding backslashes).
        if policy.can_overtype(ch)
            && next_byte == Some(ch as u8)
            && !(is_quote(ch) && preceded_by_odd_backslashes(bytes, pos))
        {
            *self.selection = Selection::collapsed(pos + 1);
            self.history.break_group();
            return PairAction::SkippedOver;
        }

        // 4. Auto-close: opening delimiter when followed by whitespace, newline, EOF, or closing punct.
        let Some(close) = policy.matching_closer(ch) else {
            return PairAction::NotHandled;
        };
        if !allows_auto_close_before(next_byte) {
            return PairAction::NotHandled;
        }
        if is_quote(ch) && quote_auto_close_blocked(text, pos, ch) {
            return PairAction::NotHandled;
        }

        self.insert_ascii_pair(pos, ch, close, timestamp_ms);
        PairAction::Mutated
    }

    /// When the collapsed caret sits directly between an empty pair allowed by `policy`,
    /// delete both characters in a single edit and return `true`.
    pub fn backspace_pair(&mut self, policy: PairPolicy, timestamp_ms: u64) -> bool {
        let text = self.buffer.text();
        let sel = self.selection.clamp(text);
        if !sel.is_empty() || sel.head == 0 || sel.head >= text.len() {
            return false;
        }
        let bytes = text.as_bytes();
        if !policy.is_backspace_pair(bytes[sel.head - 1], bytes[sel.head]) {
            return false;
        }
        let start = sel.head - 1;
        let end = sel.head + 1;
        self.history.break_group();
        self.apply_replace(
            start..end,
            "",
            Selection::collapsed(start),
            EditKind::Replace,
            timestamp_ms,
        )
    }
}

impl PairPolicy {
    fn matching_closer(self, open: char) -> Option<char> {
        match self {
            PairPolicy::Js => match open {
                '(' => Some(')'),
                '{' => Some('}'),
                '[' => Some(']'),
                '"' => Some('"'),
                '\'' => Some('\''),
                '`' => Some('`'),
                _ => None,
            },
            PairPolicy::Http { in_json_body: true } => match open {
                '{' => Some('}'),
                '[' => Some(']'),
                '"' => Some('"'),
                _ => None,
            },
            PairPolicy::Http {
                in_json_body: false,
            } => None,
        }
    }

    fn can_overtype(self, ch: char) -> bool {
        match self {
            PairPolicy::Js => matches!(ch, ')' | '}' | ']' | '"' | '\'' | '`'),
            PairPolicy::Http { in_json_body } => {
                ch == '}' || (in_json_body && matches!(ch, ']' | '"'))
            }
        }
    }

    fn is_backspace_pair(self, prev: u8, next: u8) -> bool {
        match self {
            PairPolicy::Js => matches!(
                (prev, next),
                (b'(', b')')
                    | (b'{', b'}')
                    | (b'[', b']')
                    | (b'"', b'"')
                    | (b'\'', b'\'')
                    | (b'`', b'`')
            ),
            PairPolicy::Http { in_json_body } => {
                (prev, next) == (b'{', b'}')
                    || (in_json_body && matches!((prev, next), (b'[', b']') | (b'"', b'"')))
            }
        }
    }
}

fn leading_whitespace(line: &str) -> &str {
    let end = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    &line[..end]
}

fn touched_line_bounds(line_index: &LineIndex, sel: Selection) -> (usize, usize) {
    let start_line = line_index.byte_to_line(sel.start());
    let mut end_line = line_index.byte_to_line(sel.end());
    if !sel.is_empty()
        && end_line > start_line
        && line_index.line_start(end_line) == Some(sel.end())
    {
        end_line -= 1;
    }
    (start_line, end_line)
}

/// Apply a single-line byte edit `(edit_pos, removed_len, inserted_len)` (in original coordinates)
/// to an original byte offset `orig`, updating its cumulative `delta`.
fn accumulate_offset_delta(
    orig: usize,
    delta: &mut isize,
    edit_pos: usize,
    removed_len: usize,
    inserted_len: usize,
) {
    if orig < edit_pos {
        return;
    }
    let edit_end = edit_pos + removed_len;
    if orig >= edit_end {
        *delta += inserted_len as isize - removed_len as isize;
    } else {
        // `orig` fell inside the removed slice; clamp it to `edit_pos`.
        *delta += edit_pos as isize - orig as isize;
    }
}

fn comment_token_for_syntax(syntax: SyntaxKind) -> Option<&'static str> {
    match syntax {
        SyntaxKind::Js => Some("//"),
        SyntaxKind::Http | SyntaxKind::Env => Some("#"),
        SyntaxKind::Plain => None,
    }
}

fn is_http_separator(syntax: SyntaxKind, line_text: &str) -> bool {
    syntax == SyntaxKind::Http && line_text.trim_start().starts_with("###")
}

fn is_quote(ch: char) -> bool {
    matches!(ch, '"' | '\'' | '`')
}

fn quote_auto_close_blocked(text: &str, pos: usize, quote: char) -> bool {
    pos > 0
        && text[..pos]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == quote || c == '\\')
}

fn preceded_by_odd_backslashes(bytes: &[u8], pos: usize) -> bool {
    let count = bytes[..pos]
        .iter()
        .rev()
        .take_while(|&&b| b == b'\\')
        .count();
    count % 2 == 1
}

fn allows_auto_close_before(next_byte: Option<u8>) -> bool {
    match next_byte {
        None => true,
        Some(b) => matches!(
            b,
            b' ' | b'\t' | b'\n' | b')' | b']' | b'}' | b',' | b';' | b':'
        ),
    }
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

        assert!(EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_text(" 🚀", 10));
        assert_eq!(buf.text(), "hello 🚀 world\nsecond line");
        assert_eq!(idx, LineIndex::from_text(buf.text()));

        // Delete word backward removes "🚀"
        assert!(EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).delete_word_backward(20));
        assert_eq!(buf.text(), "hello  world\nsecond line");
        assert_eq!(idx, LineIndex::from_text(buf.text()));

        // Delete word forward removes " world"
        assert!(EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).delete_word_forward(30));
        assert_eq!(buf.text(), "hello \nsecond line");
        assert_eq!(idx, LineIndex::from_text(buf.text()));

        // Cut & paste
        sel = Selection::new(0, 5);
        let cut_str = EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist)
            .cut(40)
            .unwrap();
        assert_eq!(cut_str, "hello");
        assert_eq!(buf.text(), " \nsecond line");

        sel = Selection::collapsed(buf.text().len());
        assert!(EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).paste("\r\nthird", 50));
        assert_eq!(buf.text(), " \nsecond line\nthird");
        assert_eq!(idx, LineIndex::from_text(buf.text()));

        // Delete last line removes preceding newline too.
        assert!(EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).delete_line(60));
        assert_eq!(buf.text(), " \nsecond line");
        assert_eq!(idx, LineIndex::from_text(buf.text()));

        // Snippet-style replace_range_with_selection
        let end = buf.text().len();
        assert!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).replace_range_with_selection(
                end..end,
                "\nvars.get(\"token\")",
                Selection::new(end + 11, end + 16),
                70,
            )
        );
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

        assert!(EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_text("new", 10));
        assert!(buf.is_dirty());
        assert!(buf.save(dir.path()).unwrap());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "\u{feff}GET /new\r\nX-Test: 1\r\n"
        );
    }

    #[test]
    fn auto_indent_and_smart_brace_split() {
        let mut buf = EditorBuffer::from_str_for_test("a.http.js", "  if (ok) {}");
        let mut idx = LineIndex::from_text(buf.text());
        // Caret strictly between '{' and '}'.
        let mut sel = Selection::collapsed(11);
        let mut hist = EditHistory::new();

        assert!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_newline_auto_indent(10)
        );
        assert_eq!(buf.text(), "  if (ok) {\n    \n  }");
        assert_eq!(sel, Selection::collapsed("  if (ok) {\n    ".len()));
        assert_eq!(idx, LineIndex::from_text(buf.text()));

        // Typing inside the block and pressing Enter preserves 4-space indent.
        assert!(EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_text("log(1);", 20));
        assert!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_newline_auto_indent(30)
        );
        assert_eq!(buf.text(), "  if (ok) {\n    log(1);\n    \n  }");
        assert_eq!(idx, LineIndex::from_text(buf.text()));

        // Undo reverts Enter, then text, then brace split.
        assert!(hist.undo(&mut buf, &mut idx).is_some());
        assert_eq!(buf.text(), "  if (ok) {\n    log(1);\n  }");
        assert!(hist.undo(&mut buf, &mut idx).is_some());
        assert_eq!(buf.text(), "  if (ok) {\n    \n  }");
        sel = hist.undo(&mut buf, &mut idx).unwrap();
        assert_eq!(buf.text(), "  if (ok) {}");
        assert_eq!(sel, Selection::collapsed(11));
        assert_eq!(idx, LineIndex::from_text(buf.text()));
    }

    #[test]
    fn auto_indent_after_opening_delimiter_without_closer() {
        let mut buf = EditorBuffer::from_str_for_test("a.http.js", "  const arr = [");
        let mut idx = LineIndex::from_text(buf.text());
        let mut sel = Selection::collapsed(buf.text().len());
        let mut hist = EditHistory::new();

        assert!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_newline_auto_indent(10)
        );
        assert_eq!(buf.text(), "  const arr = [\n    ");
        assert_eq!(sel, Selection::collapsed(buf.text().len()));
        assert_eq!(idx, LineIndex::from_text(buf.text()));
    }

    #[test]
    fn indent_and_outdent_collapsed_and_multiline() {
        // Collapsed tab-stop behavior: col 0 -> 2 spaces, col 1 -> 1 space.
        let mut buf = EditorBuffer::from_str_for_test("a.http.js", "a\n\nb\nc");
        let mut idx = LineIndex::from_text(buf.text());
        let mut sel = Selection::collapsed(1); // col 1 on "a"
        let mut hist = EditHistory::new();

        assert!(EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).indent_selection(10));
        assert_eq!(buf.text(), "a \n\nb\nc");
        assert_eq!(sel, Selection::collapsed(2));

        // Reset to clean multiline buffer for block indent/outdent.
        let mut buf = EditorBuffer::from_str_for_test("a.http.js", "alpha\n\nbeta\ngamma");
        let mut idx = LineIndex::from_text(buf.text());
        // Select from start of "alpha" to col 0 of "gamma" (should exclude "gamma").
        let gamma_start = "alpha\n\nbeta\n".len();
        let mut sel = Selection::new(0, gamma_start);
        let mut hist = EditHistory::new();

        assert!(EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).indent_selection(20));
        assert_eq!(buf.text(), "  alpha\n\n  beta\ngamma");
        assert_eq!(idx, LineIndex::from_text(buf.text()));

        // Outdent reverses it cleanly.
        assert!(EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).outdent_selection(30));
        assert_eq!(buf.text(), "alpha\n\nbeta\ngamma");
        assert_eq!(idx, LineIndex::from_text(buf.text()));

        // Outdent handles leading tab too.
        let mut buf = EditorBuffer::from_str_for_test("a.http.js", "\thello");
        let mut idx = LineIndex::from_text(buf.text());
        let mut sel = Selection::collapsed(3);
        let mut hist = EditHistory::new();
        assert!(EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).outdent_selection(40));
        assert_eq!(buf.text(), "hello");
        assert_eq!(sel, Selection::collapsed(2));
    }

    #[test]
    fn toggle_line_comment_across_syntaxes_and_multiline() {
        // JS multiline aligned to minimum indent, skipping blank lines.
        let mut buf =
            EditorBuffer::from_str_for_test("a.http.js", "  const a = 1;\n\n    const b = 2;");
        let mut idx = LineIndex::from_text(buf.text());
        let mut sel = Selection::new(0, buf.text().len());
        let mut hist = EditHistory::new();

        assert!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist)
                .toggle_line_comment(SyntaxKind::Js, 10)
        );
        assert_eq!(buf.text(), "  // const a = 1;\n\n  //   const b = 2;");
        assert_eq!(idx, LineIndex::from_text(buf.text()));

        // Second toggle uncomments cleanly.
        assert!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist)
                .toggle_line_comment(SyntaxKind::Js, 20)
        );
        assert_eq!(buf.text(), "  const a = 1;\n\n    const b = 2;");

        // HTTP uses `# `, Plain is a no-op.
        let mut http_buf = EditorBuffer::from_str_for_test("a.http", "GET /test");
        let mut http_idx = LineIndex::from_text(http_buf.text());
        let mut http_sel = Selection::collapsed(4);
        let mut http_hist = EditHistory::new();

        assert!(
            !EditCtx::new(&mut http_buf, &mut http_idx, &mut http_sel, &mut http_hist)
                .toggle_line_comment(SyntaxKind::Plain, 30)
        );
        assert!(
            EditCtx::new(&mut http_buf, &mut http_idx, &mut http_sel, &mut http_hist)
                .toggle_line_comment(SyntaxKind::Http, 40)
        );
        assert_eq!(http_buf.text(), "# GET /test");
        assert_eq!(http_sel, Selection::collapsed(6));

        // Undo restores original.
        http_sel = http_hist.undo(&mut http_buf, &mut http_idx).unwrap();
        assert_eq!(http_buf.text(), "GET /test");
        assert_eq!(http_sel, Selection::collapsed(4));
    }

    #[test]
    fn auto_pairs_overtype_wrap_and_backspace_pair() {
        let mut buf = EditorBuffer::from_str_for_test("a.http.js", "fn");
        let mut idx = LineIndex::from_text(buf.text());
        let mut sel = Selection::collapsed(2);
        let mut hist = EditHistory::new();

        // Auto-close '(' at EOF.
        assert_eq!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_pair_or_overtype(
                PairPolicy::Js,
                '(',
                10
            ),
            PairAction::Mutated
        );
        assert_eq!(buf.text(), "fn()");
        assert_eq!(sel, Selection::collapsed(3));

        // Overtype ')' skips over instead of duplicating.
        assert_eq!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_pair_or_overtype(
                PairPolicy::Js,
                ')',
                20
            ),
            PairAction::SkippedOver
        );
        assert_eq!(buf.text(), "fn()");
        assert_eq!(sel, Selection::collapsed(4));

        // Backspace between empty pair deletes both chars.
        sel = Selection::collapsed(3);
        assert!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist)
                .backspace_pair(PairPolicy::Js, 30)
        );
        assert_eq!(buf.text(), "fn");
        assert_eq!(sel, Selection::collapsed(2));

        // Selection wrap keeps inner text selected.
        sel = Selection::new(0, 2);
        assert_eq!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_pair_or_overtype(
                PairPolicy::Js,
                '"',
                40
            ),
            PairAction::Mutated
        );
        assert_eq!(buf.text(), "\"fn\"");
        assert_eq!(selected_text(&buf, sel), "fn");

        // Do not auto-close before identifier or quote after word char.
        let mut buf2 = EditorBuffer::from_str_for_test("a.http.js", "don");
        let mut idx2 = LineIndex::from_text(buf2.text());
        let mut sel2 = Selection::collapsed(3);
        let mut hist2 = EditHistory::new();
        assert_eq!(
            EditCtx::new(&mut buf2, &mut idx2, &mut sel2, &mut hist2).insert_pair_or_overtype(
                PairPolicy::Js,
                '\'',
                50
            ),
            PairAction::NotHandled
        );
        sel2 = Selection::collapsed(0);
        assert_eq!(
            EditCtx::new(&mut buf2, &mut idx2, &mut sel2, &mut hist2).insert_pair_or_overtype(
                PairPolicy::Js,
                '(',
                60
            ),
            PairAction::NotHandled
        );

        // Escaped quote before closing quote must NOT overtype (odd backslashes),
        // while an escaped backslash before closing quote DOES overtype (even backslashes).
        let mut esc_buf = EditorBuffer::from_str_for_test("a.http.js", "\"\\\"");
        let mut esc_idx = LineIndex::from_text(esc_buf.text());
        let mut esc_sel = Selection::collapsed(2); // `"\|"`
        let mut esc_hist = EditHistory::new();
        assert_eq!(
            EditCtx::new(&mut esc_buf, &mut esc_idx, &mut esc_sel, &mut esc_hist)
                .insert_pair_or_overtype(PairPolicy::Js, '"', 70),
            PairAction::NotHandled
        );

        let mut even_buf = EditorBuffer::from_str_for_test("a.http.js", "\"\\\\\"");
        let mut even_idx = LineIndex::from_text(even_buf.text());
        let mut even_sel = Selection::collapsed(3); // `"\\|"`
        let mut even_hist = EditHistory::new();
        assert_eq!(
            EditCtx::new(&mut even_buf, &mut even_idx, &mut even_sel, &mut even_hist)
                .insert_pair_or_overtype(PairPolicy::Js, '"', 80),
            PairAction::SkippedOver
        );
        assert_eq!(even_sel, Selection::collapsed(4));
    }

    #[test]
    fn toggle_line_comment_preserves_http_request_separators() {
        let mut buf =
            EditorBuffer::from_str_for_test("a.http", "### Get Users\nGET /users\nX-A: 1");
        let mut idx = LineIndex::from_text(buf.text());
        let mut sel = Selection::new(0, buf.text().len());
        let mut hist = EditHistory::new();

        // Commenting skips `### Get Users` and comments the request lines.
        assert!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist)
                .toggle_line_comment(SyntaxKind::Http, 10)
        );
        assert_eq!(buf.text(), "### Get Users\n# GET /users\n# X-A: 1");

        // Uncommenting strips `# ` from the request lines without touching `### Get Users`.
        assert!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist)
                .toggle_line_comment(SyntaxKind::Http, 20)
        );
        assert_eq!(buf.text(), "### Get Users\nGET /users\nX-A: 1");

        // Caret solely on a `###` separator is a no-op.
        sel = Selection::collapsed(5);
        assert!(
            !EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist)
                .toggle_line_comment(SyntaxKind::Http, 30)
        );
        assert_eq!(buf.text(), "### Get Users\nGET /users\nX-A: 1");
    }

    #[test]
    fn http_pairing_auto_closes_double_braces_and_json_delimiters_only_in_json() {
        // Outside JSON body: single `{`, `(`, `"` do not auto-pair, while second `{` yields `{{|}}`.
        let mut buf = EditorBuffer::from_str_for_test("a.http", "GET /users");
        let mut idx = LineIndex::from_text(buf.text());
        let mut sel = Selection::collapsed(4); // `GET |/users`
        let mut hist = EditHistory::new();
        let outside = PairPolicy::Http {
            in_json_body: false,
        };
        let inside = PairPolicy::Http { in_json_body: true };

        assert_eq!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist)
                .insert_pair_or_overtype(outside, '"', 10),
            PairAction::NotHandled
        );
        assert_eq!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist)
                .insert_pair_or_overtype(outside, '{', 10),
            PairAction::NotHandled
        );
        EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).insert_text("{", 10);
        assert_eq!(buf.text(), "GET {/users");
        assert_eq!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist)
                .insert_pair_or_overtype(outside, '{', 20),
            PairAction::Mutated
        );
        assert_eq!(buf.text(), "GET {{}}/users");
        assert_eq!(sel, Selection::collapsed(6));

        // Typing `}}` skips over both closing braces.
        assert_eq!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist)
                .insert_pair_or_overtype(outside, '}', 30),
            PairAction::SkippedOver
        );
        assert_eq!(
            EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist)
                .insert_pair_or_overtype(outside, '}', 40),
            PairAction::SkippedOver
        );
        assert_eq!(sel, Selection::collapsed(8));

        // Backspace inside `{{|}}` removes inner `{}` and second backspace removes outer `{}`.
        sel = Selection::collapsed(6);
        assert!(EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).backspace_pair(outside, 50));
        assert_eq!(buf.text(), "GET {}/users");
        assert!(EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist).backspace_pair(outside, 60));
        assert_eq!(buf.text(), "GET /users");

        // Inside JSON body: `{`, `[`, `"` auto-close, `{|}` + `{` becomes `{{|}}`, `'` stays unpaired.
        let mut jbuf = EditorBuffer::from_str_for_test("a.http", "");
        let mut jidx = LineIndex::from_text(jbuf.text());
        let mut jsel = Selection::collapsed(0);
        let mut jhist = EditHistory::new();

        assert_eq!(
            EditCtx::new(&mut jbuf, &mut jidx, &mut jsel, &mut jhist)
                .insert_pair_or_overtype(inside, '\'', 10),
            PairAction::NotHandled
        );
        assert_eq!(
            EditCtx::new(&mut jbuf, &mut jidx, &mut jsel, &mut jhist)
                .insert_pair_or_overtype(inside, '{', 20),
            PairAction::Mutated
        );
        assert_eq!(jbuf.text(), "{}");
        assert_eq!(
            EditCtx::new(&mut jbuf, &mut jidx, &mut jsel, &mut jhist)
                .insert_pair_or_overtype(inside, '{', 30),
            PairAction::Mutated
        );
        assert_eq!(jbuf.text(), "{{}}");
        assert_eq!(jsel, Selection::collapsed(2));
        assert_eq!(
            EditCtx::new(&mut jbuf, &mut jidx, &mut jsel, &mut jhist)
                .insert_pair_or_overtype(inside, '"', 40),
            PairAction::Mutated
        );
        assert_eq!(jbuf.text(), "{{\"\"}}");
        assert!(
            EditCtx::new(&mut jbuf, &mut jidx, &mut jsel, &mut jhist).backspace_pair(inside, 50)
        );
        assert_eq!(jbuf.text(), "{{}}");
    }

    #[test]
    fn pair_policy_wrapping_backward_utf8_and_mid_prefix_clamping() {
        let outside = PairPolicy::Http {
            in_json_body: false,
        };
        let inside = PairPolicy::Http { in_json_body: true };

        // Outside JSON body: wrapping a non-empty selection is NotHandled.
        let mut buf = EditorBuffer::from_str_for_test("a.http", "café");
        let mut idx = LineIndex::from_text(buf.text());
        let mut sel = Selection::new(buf.text().len(), 0); // backward UTF-8 selection
        let mut hist = EditHistory::new();
        for ch in ['{', '[', '"'] {
            assert_eq!(
                EditCtx::new(&mut buf, &mut idx, &mut sel, &mut hist)
                    .insert_pair_or_overtype(outside, ch, 10),
                PairAction::NotHandled
            );
        }
        assert_eq!(buf.text(), "café");

        // Inside JSON body: backward UTF-8 selection wraps cleanly and preserves direction.
        for (open, expected, expected_sel) in [
            ('"', "\"café\"", Selection::new(6, 1)),
            ('[', "[café]", Selection::new(6, 1)),
            ('{', "{café}", Selection::new(6, 1)),
        ] {
            let mut jbuf = EditorBuffer::from_str_for_test("a.http", "café");
            let mut jidx = LineIndex::from_text(jbuf.text());
            let mut jsel = Selection::new(jbuf.text().len(), 0);
            let mut jhist = EditHistory::new();
            assert_eq!(
                EditCtx::new(&mut jbuf, &mut jidx, &mut jsel, &mut jhist)
                    .insert_pair_or_overtype(inside, open, 20),
                PairAction::Mutated
            );
            assert_eq!(jbuf.text(), expected);
            assert_eq!(jsel, expected_sel);
            assert_eq!(jidx, LineIndex::from_text(jbuf.text()));
        }

        // Mid-prefix outdent clamps anchor/head inside the removed prefix to line start.
        let mut obuf = EditorBuffer::from_str_for_test("a.http.js", "  alpha\n  beta");
        let mut oidx = LineIndex::from_text(obuf.text());
        let beta_mid = "  alpha\n".len() + 1;
        let mut osel = Selection::new(1, beta_mid);
        let mut ohist = EditHistory::new();
        assert!(EditCtx::new(&mut obuf, &mut oidx, &mut osel, &mut ohist).outdent_selection(30));
        assert_eq!(obuf.text(), "alpha\nbeta");
        assert_eq!(osel, Selection::new(0, "alpha\n".len()));

        // Mid-prefix uncomment clamps anchor/head inside the removed `// ` prefix.
        let mut cbuf = EditorBuffer::from_str_for_test("a.http.js", "// one\n// two");
        let mut cidx = LineIndex::from_text(cbuf.text());
        let mut csel = Selection::new(1, "// one\n".len() + 2);
        let mut chist = EditHistory::new();
        assert!(
            EditCtx::new(&mut cbuf, &mut cidx, &mut csel, &mut chist)
                .toggle_line_comment(SyntaxKind::Js, 40)
        );
        assert_eq!(cbuf.text(), "one\ntwo");
        assert_eq!(csel, Selection::new(0, "one\n".len()));

        // All-blank/whitespace multiline selections: comment adds prefix at each line start,
        // and indent skips truly empty lines while indenting whitespace-only lines.
        let mut wbuf = EditorBuffer::from_str_for_test("a.http.js", "\n   \n");
        let mut widx = LineIndex::from_text(wbuf.text());
        let mut wsel = Selection::new(0, wbuf.text().len());
        let mut whist = EditHistory::new();
        assert!(EditCtx::new(&mut wbuf, &mut widx, &mut wsel, &mut whist).indent_selection(50));
        assert_eq!(wbuf.text(), "\n     \n");
        assert_eq!(widx, LineIndex::from_text(wbuf.text()));
        assert!(
            EditCtx::new(&mut wbuf, &mut widx, &mut wsel, &mut whist)
                .toggle_line_comment(SyntaxKind::Js, 60)
        );
        assert_eq!(wbuf.text(), "// \n//      \n");
        assert_eq!(widx, LineIndex::from_text(wbuf.text()));
    }
}
