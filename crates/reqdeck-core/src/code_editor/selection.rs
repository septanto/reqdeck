use crate::code_editor::line_index::{
    LineIndex, clamp_to_char_boundary, next_char_boundary, prev_char_boundary,
};
use std::ops::Range;

/// Caret and selection range represented as UTF-8 byte offsets.
///
/// When `anchor == head`, the selection is a collapsed caret.
/// When `anchor != head`, `head` is the moving/active end of the selection.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub const fn collapsed(pos: usize) -> Self {
        Self {
            anchor: pos,
            head: pos,
        }
    }

    pub const fn new(anchor: usize, head: usize) -> Self {
        Self { anchor, head }
    }

    pub const fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    pub const fn start(&self) -> usize {
        if self.anchor <= self.head {
            self.anchor
        } else {
            self.head
        }
    }

    pub const fn end(&self) -> usize {
        if self.anchor >= self.head {
            self.anchor
        } else {
            self.head
        }
    }

    pub const fn range(&self) -> Range<usize> {
        self.start()..self.end()
    }

    /// Clamp both endpoints to valid UTF-8 char boundaries in `text`.
    pub fn clamp(self, text: &str) -> Self {
        Self {
            anchor: clamp_to_char_boundary(text, self.anchor),
            head: clamp_to_char_boundary(text, self.head),
        }
    }

    /// Move the caret to `pos`, preserving `anchor` when `extend` is true.
    pub const fn move_to(self, pos: usize, extend: bool) -> Self {
        if extend {
            Self {
                anchor: self.anchor,
                head: pos,
            }
        } else {
            Self::collapsed(pos)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CharClass {
    Word,
    Whitespace,
    Punctuation,
}

fn classify_char(ch: char) -> CharClass {
    if ch.is_alphanumeric() || ch == '_' {
        CharClass::Word
    } else if ch.is_whitespace() {
        CharClass::Whitespace
    } else {
        CharClass::Punctuation
    }
}

/// Find the previous word boundary before `byte` (for `Ctrl+Left` / `Ctrl+Backspace`).
pub fn prev_word_boundary(text: &str, byte: usize) -> usize {
    let mut pos = clamp_to_char_boundary(text, byte);
    if pos == 0 {
        return 0;
    }

    // Step over any preceding whitespace first.
    while pos > 0 {
        let prev = prev_char_boundary(text, pos);
        let ch = text[prev..pos].chars().next().unwrap();
        if classify_char(ch) == CharClass::Whitespace {
            pos = prev;
        } else {
            break;
        }
    }
    if pos == 0 {
        return 0;
    }

    // Then step over a contiguous run of the same non-whitespace class.
    let target = {
        let prev = prev_char_boundary(text, pos);
        classify_char(text[prev..pos].chars().next().unwrap())
    };
    while pos > 0 {
        let prev = prev_char_boundary(text, pos);
        let ch = text[prev..pos].chars().next().unwrap();
        if classify_char(ch) == target {
            pos = prev;
        } else {
            break;
        }
    }
    pos
}

/// Find the next word boundary after `byte` (for `Ctrl+Right` / `Ctrl+Delete`).
pub fn next_word_boundary(text: &str, byte: usize) -> usize {
    let mut pos = clamp_to_char_boundary(text, byte);
    if pos >= text.len() {
        return text.len();
    }

    // Step over any leading whitespace first.
    while pos < text.len() {
        let ch = text[pos..].chars().next().unwrap();
        if classify_char(ch) == CharClass::Whitespace {
            pos += ch.len_utf8();
        } else {
            break;
        }
    }
    if pos >= text.len() {
        return text.len();
    }

    // Then step over a contiguous run of the same non-whitespace class.
    let target = classify_char(text[pos..].chars().next().unwrap());
    while pos < text.len() {
        let ch = text[pos..].chars().next().unwrap();
        if classify_char(ch) == target {
            pos += ch.len_utf8();
        } else {
            break;
        }
    }
    pos
}

/// Select the contiguous token/whitespace run around `byte` on the same line (double-click).
pub fn word_range_at(text: &str, byte: usize) -> Range<usize> {
    let pos = clamp_to_char_boundary(text, byte);
    if text.is_empty() {
        return 0..0;
    }

    // Prefer the char at `pos` unless we are at EOF or a newline, in which case look left.
    let pivot = match text[pos..].chars().next() {
        Some(ch) if ch != '\n' => pos,
        _ => {
            if pos == 0 {
                return 0..0;
            }
            let prev = prev_char_boundary(text, pos);
            match text[prev..pos].chars().next() {
                Some(ch) if ch != '\n' => prev,
                _ => return pos..pos,
            }
        }
    };

    let target = classify_char(text[pivot..].chars().next().unwrap());
    let mut start = pivot;
    while start > 0 {
        let prev = prev_char_boundary(text, start);
        let ch = text[prev..start].chars().next().unwrap();
        if ch == '\n' || classify_char(ch) != target {
            break;
        }
        start = prev;
    }

    let mut end = next_char_boundary(text, pivot);
    while end < text.len() {
        let ch = text[end..].chars().next().unwrap();
        if ch == '\n' || classify_char(ch) != target {
            break;
        }
        end += ch.len_utf8();
    }
    start..end
}

/// Select the full logical line containing `byte`, including its trailing `\n` if any (triple-click).
pub fn line_range_at(index: &LineIndex, byte: usize) -> Range<usize> {
    let line = index.byte_to_line(byte);
    index.line_byte_range(line)
}

/// Smart Home: jump to first non-whitespace character on the line, or to column 0 if
/// already at or before the first non-whitespace character.
pub fn smart_home(text: &str, index: &LineIndex, byte: usize) -> usize {
    let pos = clamp_to_char_boundary(text, byte);
    let line = index.byte_to_line(pos);
    let content = index.line_content_range(text, line);
    let first_non_ws = text[content.clone()]
        .char_indices()
        .find(|&(_, ch)| !ch.is_whitespace())
        .map(|(i, _)| content.start + i)
        .unwrap_or(content.start);
    if pos == first_non_ws && pos != content.start {
        content.start
    } else {
        first_non_ws
    }
}

/// End of the logical line's content (before trailing `\n`).
pub fn line_end(text: &str, index: &LineIndex, byte: usize) -> usize {
    let pos = clamp_to_char_boundary(text, byte);
    let line = index.byte_to_line(pos);
    index.line_content_range(text, line).end
}

pub fn move_left(text: &str, sel: Selection, extend: bool) -> Selection {
    let sel = sel.clamp(text);
    if !extend && !sel.is_empty() {
        return Selection::collapsed(sel.start());
    }
    let next = prev_char_boundary(text, sel.head);
    sel.move_to(next, extend)
}

pub fn move_right(text: &str, sel: Selection, extend: bool) -> Selection {
    let sel = sel.clamp(text);
    if !extend && !sel.is_empty() {
        return Selection::collapsed(sel.end());
    }
    let next = next_char_boundary(text, sel.head);
    sel.move_to(next, extend)
}

pub fn move_word_left(text: &str, sel: Selection, extend: bool) -> Selection {
    let sel = sel.clamp(text);
    let next = prev_word_boundary(text, sel.head);
    sel.move_to(next, extend)
}

pub fn move_word_right(text: &str, sel: Selection, extend: bool) -> Selection {
    let sel = sel.clamp(text);
    let next = next_word_boundary(text, sel.head);
    sel.move_to(next, extend)
}

pub fn move_line_start(text: &str, index: &LineIndex, sel: Selection, extend: bool) -> Selection {
    let sel = sel.clamp(text);
    let target = smart_home(text, index, sel.head);
    sel.move_to(target, extend)
}

pub fn move_line_end(text: &str, index: &LineIndex, sel: Selection, extend: bool) -> Selection {
    let sel = sel.clamp(text);
    let target = line_end(text, index, sel.head);
    sel.move_to(target, extend)
}

pub fn move_doc_start(sel: Selection, extend: bool) -> Selection {
    sel.move_to(0, extend)
}

pub fn move_doc_end(text: &str, sel: Selection, extend: bool) -> Selection {
    sel.move_to(text.len(), extend)
}

pub fn select_all(text: &str) -> Selection {
    Selection::new(0, text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_right_collapse_and_extend_utf8() {
        let text = "aé🚀b";
        let sel = Selection::new(1, 7); // "é🚀"
        assert_eq!(move_left(text, sel, false), Selection::collapsed(1));
        assert_eq!(move_right(text, sel, false), Selection::collapsed(7));

        let extended = move_right(text, Selection::collapsed(1), true);
        assert_eq!(extended, Selection::new(1, 3)); // "é"
        let extended = move_right(text, extended, true);
        assert_eq!(extended, Selection::new(1, 7)); // "é🚀"
    }

    #[test]
    fn word_boundaries_and_double_click() {
        let text = "foo_bar.baz(123)\n  next";
        assert_eq!(next_word_boundary(text, 0), 7); // "foo_bar"
        assert_eq!(next_word_boundary(text, 7), 8); // "."
        assert_eq!(next_word_boundary(text, 8), 11); // "baz"
        assert_eq!(prev_word_boundary(text, text.len()), text.len() - 4); // "next"
        assert_eq!(prev_word_boundary(text, text.len() - 4), 15); // ")"

        assert_eq!(&text[word_range_at(text, 2)], "foo_bar");
        assert_eq!(&text[word_range_at(text, 7)], ".");
        // Double-click at newline selects the preceding token on that line.
        let nl = text.find('\n').unwrap();
        assert_eq!(&text[word_range_at(text, nl)], ")");
    }

    #[test]
    fn smart_home_and_triple_click() {
        let text = "    let x = 1;\nsecond";
        let idx = LineIndex::from_text(text);
        assert_eq!(smart_home(text, &idx, 10), 4);
        assert_eq!(smart_home(text, &idx, 4), 0);
        assert_eq!(smart_home(text, &idx, 0), 4);
        assert_eq!(line_end(text, &idx, 2), 14);

        assert_eq!(&text[line_range_at(&idx, 5)], "    let x = 1;\n");
        assert_eq!(&text[line_range_at(&idx, 18)], "second");
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn selection_ordering_and_move_invariants(
                anchor in any::<usize>(),
                head in any::<usize>(),
                pos in any::<usize>(),
            ) {
                let sel = Selection::new(anchor, head);
                prop_assert!(sel.start() <= sel.end());
                prop_assert_eq!(sel.is_empty(), sel.start() == sel.end());
                prop_assert_eq!(sel.range(), sel.start()..sel.end());

                let collapsed = sel.move_to(pos, false);
                prop_assert!(collapsed.is_empty());
                prop_assert_eq!(collapsed.start(), pos);
                prop_assert_eq!(collapsed.end(), pos);

                let extended = sel.move_to(pos, true);
                prop_assert_eq!(extended.anchor, anchor);
                prop_assert_eq!(extended.head, pos);
            }

            #[test]
            fn unicode_navigation_never_panics_and_stays_on_char_boundaries(
                text in ".{0,64}",
                anchor in 0usize..128,
                head in 0usize..128,
                extend in any::<bool>(),
            ) {
                let idx = LineIndex::from_text(&text);
                let sel = Selection::new(anchor, head);
                let assert_valid = |s: Selection| {
                    assert!(s.anchor <= text.len());
                    assert!(s.head <= text.len());
                    assert!(text.is_char_boundary(s.anchor));
                    assert!(text.is_char_boundary(s.head));
                };

                assert_valid(sel.clamp(&text));
                assert_valid(move_left(&text, sel, extend));
                assert_valid(move_right(&text, sel, extend));
                assert_valid(move_word_left(&text, sel, extend));
                assert_valid(move_word_right(&text, sel, extend));
                assert_valid(move_line_start(&text, &idx, sel, extend));
                assert_valid(move_line_end(&text, &idx, sel, extend));
                assert_valid(select_all(&text));

                let wr = word_range_at(&text, head);
                prop_assert!(wr.start <= wr.end && wr.end <= text.len());
                prop_assert!(text.is_char_boundary(wr.start));
                prop_assert!(text.is_char_boundary(wr.end));

                let lr = line_range_at(&idx, head);
                prop_assert!(lr.start <= lr.end && lr.end <= text.len());
                prop_assert!(text.is_char_boundary(lr.start));
                prop_assert!(text.is_char_boundary(lr.end));
            }
        }
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::*;

    #[kani::proof]
    fn selection_ordering_and_range_invariants() {
        let anchor: usize = kani::any();
        let head: usize = kani::any();
        let sel = Selection::new(anchor, head);

        assert!(sel.start() <= sel.end());
        assert_eq!(sel.is_empty(), sel.start() == sel.end());
        assert_eq!(sel.range(), sel.start()..sel.end());
        assert!(
            (sel.start() == anchor && sel.end() == head)
                || (sel.start() == head && sel.end() == anchor)
        );
    }

    #[kani::proof]
    fn selection_move_to_collapse_and_extend() {
        let anchor: usize = kani::any();
        let head: usize = kani::any();
        let pos: usize = kani::any();
        let sel = Selection::new(anchor, head);

        let collapsed = sel.move_to(pos, false);
        assert!(collapsed.is_empty());
        assert_eq!(collapsed.start(), pos);
        assert_eq!(collapsed.end(), pos);

        let extended = sel.move_to(pos, true);
        assert_eq!(extended.anchor, anchor);
        assert_eq!(extended.head, pos);
    }

    #[kani::proof]
    #[kani::unwind(5)]
    fn selection_clamp_always_lands_on_utf8_boundaries() {
        // Multi-byte UTF-8 sample covering 1-, 2-, 3-, and 4-byte scalars.
        let text = "aé世🚀";
        let anchor: usize = kani::any();
        let head: usize = kani::any();

        let clamped = Selection::new(anchor, head).clamp(text);
        assert!(clamped.anchor <= text.len());
        assert!(clamped.head <= text.len());
        assert!(text.is_char_boundary(clamped.anchor));
        assert!(text.is_char_boundary(clamped.head));
    }
}
