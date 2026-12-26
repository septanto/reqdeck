use std::ops::Range;

/// Line-start byte offset table for `\n`-normalized UTF-8 text.
///
/// Always contains at least one line (`starts[0] == 0`), even for an empty string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineIndex {
    starts: Vec<usize>,
    text_len: usize,
}

impl Default for LineIndex {
    fn default() -> Self {
        Self {
            starts: vec![0],
            text_len: 0,
        }
    }
}

impl LineIndex {
    /// Build a [`LineIndex`] by scanning `text` once for `\n` bytes.
    pub fn from_text(text: &str) -> Self {
        let mut starts = vec![0];
        for (idx, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                starts.push(idx + 1);
            }
        }
        Self {
            starts,
            text_len: text.len(),
        }
    }

    /// Total byte length of the indexed text.
    pub fn text_len(&self) -> usize {
        self.text_len
    }

    /// Total number of logical lines (`>= 1`).
    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    /// Starting byte offset of 0-based `line`, or `None` if out of range.
    pub fn line_start(&self, line: usize) -> Option<usize> {
        self.starts.get(line).copied()
    }

    /// Byte range of 0-based `line`, including its trailing `\n` if present.
    /// Clamps `line` to the last line if out of range.
    pub fn line_byte_range(&self, line: usize) -> Range<usize> {
        let last = self.starts.len().saturating_sub(1);
        let line = line.min(last);
        let start = self.starts[line];
        let end = self.starts.get(line + 1).copied().unwrap_or(self.text_len);
        start..end
    }

    /// Byte range of 0-based `line` excluding its trailing `\n` (if present).
    pub fn line_content_range(&self, text: &str, line: usize) -> Range<usize> {
        let range = self.line_byte_range(line);
        let end = if range.end > range.start && text.as_bytes().get(range.end - 1) == Some(&b'\n') {
            range.end - 1
        } else {
            range.end
        };
        range.start..end
    }

    /// Map a byte offset to its 0-based logical line index in `O(log L)`.
    pub fn byte_to_line(&self, byte: usize) -> usize {
        let clamped = byte.min(self.text_len);
        self.starts
            .partition_point(|&start| start <= clamped)
            .saturating_sub(1)
    }

    /// Map a byte offset to `(line, char_col)` where `char_col` is UTF-8 scalar count from line start.
    pub fn byte_to_line_col(&self, text: &str, byte: usize) -> (usize, usize) {
        let clamped = clamp_to_char_boundary(text, byte);
        let line = self.byte_to_line(clamped);
        let start = self.starts[line];
        let col = text[start..clamped].chars().count();
        (line, col)
    }

    /// Map `(line, char_col)` to a valid UTF-8 byte offset, clamped to the line's content end.
    pub fn line_col_to_byte(&self, text: &str, line: usize, char_col: usize) -> usize {
        let content = self.line_content_range(text, line);
        let slice = &text[content.clone()];
        let offset = slice
            .char_indices()
            .nth(char_col)
            .map(|(i, _)| i)
            .unwrap_or(slice.len());
        content.start + offset
    }

    /// Incrementally update the line table after replacing `range` with `replacement`.
    pub fn apply_edit(&mut self, range: Range<usize>, replacement: &str) {
        assert!(
            range.start <= range.end && range.end <= self.text_len,
            "edit range {range:?} out of bounds for LineIndex len {}",
            self.text_len
        );

        let first_affected = self.starts.partition_point(|&start| start <= range.start);
        let after_removed = self.starts.partition_point(|&start| start <= range.end);

        let removed_len = range.end - range.start;
        let inserted_len = replacement.len();
        let delta = inserted_len as isize - removed_len as isize;

        let mut new_starts = Vec::new();
        for (idx, byte) in replacement.bytes().enumerate() {
            if byte == b'\n' {
                new_starts.push(range.start + idx + 1);
            }
        }

        if delta != 0 {
            for start in &mut self.starts[after_removed..] {
                *start = (*start as isize + delta) as usize;
            }
        }

        self.starts
            .splice(first_affected..after_removed, new_starts);
        self.text_len = (self.text_len as isize + delta) as usize;
    }
}

/// Clamp `byte` to `<= text.len()` and floor it to the nearest valid UTF-8 char boundary.
pub fn clamp_to_char_boundary(text: &str, byte: usize) -> usize {
    let mut pos = byte.min(text.len());
    while pos > 0 && !text.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

/// Return the byte offset of the UTF-8 char immediately preceding `byte` (or `0`).
pub fn prev_char_boundary(text: &str, byte: usize) -> usize {
    let pos = clamp_to_char_boundary(text, byte);
    if pos == 0 {
        return 0;
    }
    text[..pos]
        .char_indices()
        .next_back()
        .map(|(idx, _)| idx)
        .unwrap_or(0)
}

/// Return the byte offset immediately after the UTF-8 char starting at `byte` (or `text.len()`).
pub fn next_char_boundary(text: &str, byte: usize) -> usize {
    let pos = clamp_to_char_boundary(text, byte);
    if pos >= text.len() {
        return text.len();
    }
    let ch = text[pos..].chars().next().unwrap();
    pos + ch.len_utf8()
}

/// Convert a 0-based UTF-8 scalar (`char`) index into a byte offset, clamped to `text.len()`.
pub fn char_index_to_byte(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map(|(idx, _)| idx)
        .unwrap_or(text.len())
}

/// Convert a byte offset into a 0-based UTF-8 scalar (`char`) index.
pub fn byte_to_char_index(text: &str, byte: usize) -> usize {
    let clamped = clamp_to_char_boundary(text, byte);
    text[..clamped].chars().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_trailing_newline_indexing() {
        let empty = LineIndex::from_text("");
        assert_eq!(empty.line_count(), 1);
        assert_eq!(empty.line_byte_range(0), 0..0);
        assert_eq!(empty.line_content_range("", 0), 0..0);
        assert_eq!(empty.byte_to_line(0), 0);

        let text = "abc\n";
        let idx = LineIndex::from_text(text);
        assert_eq!(idx.line_count(), 2);
        assert_eq!(idx.line_byte_range(0), 0..4);
        assert_eq!(idx.line_content_range(text, 0), 0..3);
        assert_eq!(idx.line_byte_range(1), 4..4);
        assert_eq!(idx.line_content_range(text, 1), 4..4);
        assert_eq!(idx.byte_to_line(3), 0);
        assert_eq!(idx.byte_to_line(4), 1);
    }

    #[test]
    fn unicode_line_and_column_conversions() {
        let text = "café\n世界🚀\nend";
        let idx = LineIndex::from_text(text);
        assert_eq!(idx.line_count(), 3);
        assert_eq!(idx.line_start(0), Some(0));
        assert_eq!(idx.line_start(1), Some("café\n".len()));
        assert_eq!(idx.line_start(2), Some("café\n世界🚀\n".len()));
        assert_eq!(idx.line_start(3), None);

        let rocket_byte = "café\n世界".len();
        assert_eq!(idx.byte_to_line_col(text, rocket_byte), (1, 2));
        assert_eq!(idx.line_col_to_byte(text, 1, 2), rocket_byte);
        assert_eq!(idx.line_col_to_byte(text, 1, 99), "café\n世界🚀".len());

        // Mid-codepoint byte clamps down to char boundary.
        assert_eq!(clamp_to_char_boundary(text, rocket_byte + 2), rocket_byte);
        assert_eq!(next_char_boundary(text, rocket_byte), rocket_byte + 4);
        assert_eq!(prev_char_boundary(text, rocket_byte + 4), rocket_byte);

        let char_idx = byte_to_char_index(text, rocket_byte);
        assert_eq!(char_idx, 7); // c a f é \n 世 界
        assert_eq!(char_index_to_byte(text, char_idx), rocket_byte);
    }

    #[test]
    fn incremental_apply_edit_matches_full_rebuild() {
        let mut text = "alpha\nbeta\ngamma\n".to_owned();
        let mut idx = LineIndex::from_text(&text);

        let edits: Vec<(Range<usize>, &str)> = vec![
            // Insert within a line (no newline)
            (2..2, "123"),
            // Insert multiple newlines at start
            (0..0, "head\nline2\n"),
            // Delete across a newline boundary
            (4..12, ""),
            // Replace multi-line span with multi-line UTF-8 text
            (3..14, "é\n🚀\n世界"),
            // Delete to empty
            (0..22, ""),
            // Re-populate
            (0..0, "one\ntwo"),
        ];

        for (range, replacement) in edits {
            let clamped = range.start.min(text.len())..range.end.min(text.len());
            let start = clamp_to_char_boundary(&text, clamped.start);
            let end = clamp_to_char_boundary(&text, clamped.end.max(start));
            text.replace_range(start..end, replacement);
            idx.apply_edit(start..end, replacement);
            assert_eq!(
                idx,
                LineIndex::from_text(&text),
                "mismatch after edit {start}..{end} -> {replacement:?}, text={text:?}"
            );
        }
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn line_index_invariants_and_roundtrips(
                text in "[a-zA-Z0-9 \n\t\u{00e9}\u{4e16}\u{1f680}]{0,64}",
                probe in 0usize..128,
            ) {
                let idx = LineIndex::from_text(&text);
                prop_assert!(idx.line_count() >= 1);
                prop_assert_eq!(idx.line_start(0), Some(0));
                prop_assert_eq!(idx.text_len(), text.len());

                let clamped = clamp_to_char_boundary(&text, probe);
                prop_assert!(clamped <= text.len());
                prop_assert!(text.is_char_boundary(clamped));

                let line = idx.byte_to_line(clamped);
                prop_assert!(line < idx.line_count());
                let range = idx.line_byte_range(line);
                prop_assert!(range.start <= clamped && clamped <= range.end);

                let (l, c) = idx.byte_to_line_col(&text, clamped);
                prop_assert_eq!(l, line);
                // If `clamped` is within line content (not after trailing `\n`), round-trip matches.
                let content = idx.line_content_range(&text, l);
                if clamped <= content.end {
                    prop_assert_eq!(idx.line_col_to_byte(&text, l, c), clamped);
                }

                let char_idx = byte_to_char_index(&text, clamped);
                prop_assert_eq!(char_index_to_byte(&text, char_idx), clamped);
            }

            #[test]
            fn incremental_apply_edit_always_matches_full_rebuild(
                initial in "[a-z\n\u{00e9}\u{1f680}]{0,32}",
                edits in prop::collection::vec(
                    (0usize..48, 0usize..48, "[a-z\n\u{00e9}\u{1f680}]{0,16}"),
                    1..12,
                ),
            ) {
                let mut text = initial;
                let mut idx = LineIndex::from_text(&text);

                for (raw_a, raw_b, replacement) in edits {
                    let a = clamp_to_char_boundary(&text, raw_a);
                    let b = clamp_to_char_boundary(&text, raw_b);
                    let (start, end) = if a <= b { (a, b) } else { (b, a) };

                    text.replace_range(start..end, &replacement);
                    idx.apply_edit(start..end, &replacement);
                    prop_assert_eq!(&idx, &LineIndex::from_text(&text));
                }
            }
        }
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::*;

    #[kani::proof]
    #[kani::unwind(6)]
    fn char_boundary_helpers_stay_in_bounds_for_any_offset() {
        let text = "aé世🚀";
        let offset: usize = kani::any();

        let clamped = clamp_to_char_boundary(text, offset);
        assert!(clamped <= text.len());
        assert!(text.is_char_boundary(clamped));

        let prev = prev_char_boundary(text, offset);
        assert!(prev <= clamped);
        assert!(text.is_char_boundary(prev));

        let next = next_char_boundary(text, offset);
        assert!(next >= clamped && next <= text.len());
        assert!(text.is_char_boundary(next));
    }

    #[kani::proof]
    #[kani::unwind(5)]
    fn line_index_bounds_hold_for_all_3_byte_newline_patterns() {
        let mut bytes = [b'a'; 3];
        for slot in &mut bytes {
            if kani::any() {
                *slot = b'\n';
            }
        }
        // SAFETY: Every byte is either `b'a'` or `b'\n'`, both valid ASCII UTF-8.
        let text = unsafe { std::str::from_utf8_unchecked(&bytes) };

        let idx = LineIndex::from_text(text);
        assert!(idx.line_count() >= 1);
        assert_eq!(idx.line_start(0), Some(0));
        assert_eq!(idx.text_len(), bytes.len());

        let probe_byte: usize = kani::any();
        let line = idx.byte_to_line(probe_byte);
        assert!(line < idx.line_count());

        let probe_line: usize = kani::any();
        let range = idx.line_byte_range(probe_line);
        assert!(range.start <= range.end && range.end <= bytes.len());
    }
}
