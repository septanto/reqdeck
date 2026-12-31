//! UI-agnostic JSON body fold detection and display-line projection for the Raw `.http` editor.
//!
//! Folding uses VS Code semantics: collapsing a region `(open_line, close_line)` hides the
//! interior lines `(open_line + 1)..close_line` while keeping the closing `}` / `]` line visible.
//! This prevents shared lines such as `}, {` in JSON arrays of objects from being swallowed.

use crate::{
    body::parse_whole_body_file_directive,
    code_editor::LineIndex,
    highlight::{Span, TokenKind},
    parser::{HttpBlockScanner, HttpLineKind},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    ops::Range,
};

/// One visible line of a foldable code document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeRow {
    /// 0-based line index in the document text.
    pub line: usize,
    /// Fold opening on this line: `(close line, hidden line count)`.
    pub fold: Option<(usize, usize)>,
    /// Whether that fold is currently collapsed.
    pub collapsed: bool,
}

/// Flatten `line_count` lines into visible rows, hiding the interior of every
/// collapsed fold (including folds nested inside it).
pub fn visible_code_rows(
    folds: &HashMap<usize, usize>,
    line_count: usize,
    collapsed: &HashSet<usize>,
) -> Vec<CodeRow> {
    let mut rows = Vec::with_capacity(line_count);
    let mut line = 0usize;
    while line < line_count {
        let fold = folds
            .get(&line)
            .copied()
            .filter(|close| *close > line)
            .map(|close| (close, close - line));
        let is_collapsed = fold.is_some_and(|_| collapsed.contains(&line));
        rows.push(CodeRow {
            line,
            fold,
            collapsed: is_collapsed,
        });
        line = match (fold, is_collapsed) {
            (Some((close, _)), true) => close + 1,
            _ => line + 1,
        };
    }
    rows
}

/// Partition valid folds into `(top_level, nested)` in a single O(F log F) sweep.
pub fn partition_folds(folds: &HashMap<usize, usize>) -> (Vec<usize>, Vec<usize>) {
    let mut ranges: Vec<(usize, usize)> = folds
        .iter()
        .filter(|(open, close)| close > open)
        .map(|(open, close)| (*open, *close))
        .collect();
    ranges.sort_unstable();
    let mut top = Vec::new();
    let mut nested = Vec::new();
    let mut current_end: Option<usize> = None;
    for (open, close) in ranges {
        match current_end {
            Some(end) if open <= end => nested.push(open),
            _ => {
                top.push(open);
                current_end = Some(close);
            }
        }
    }
    (top, nested)
}

/// Return the innermost uncollapsed fold opening line covering `caret_line`, if any.
pub fn caret_collapse_target(
    folds: &[FoldRegion],
    collapsed: &BTreeSet<usize>,
    caret_line: usize,
) -> Option<usize> {
    folds
        .iter()
        .copied()
        .filter(|fold| {
            fold.open_line <= caret_line
                && caret_line <= fold.close_line
                && !collapsed.contains(&fold.open_line)
        })
        .min_by_key(|fold| fold.close_line - fold.open_line)
        .map(|fold| fold.open_line)
}

/// Return the collapsed fold opening line to expand for a caret sitting on `caret_line`
/// (its opener, inside it, or on its closing line).
pub fn caret_expand_target(
    folds: &[FoldRegion],
    fold_map: &FoldMap,
    collapsed: &BTreeSet<usize>,
    caret_line: usize,
) -> Option<usize> {
    if collapsed.contains(&caret_line) {
        Some(caret_line)
    } else {
        fold_map.enclosing_collapsed_opener(caret_line).or_else(|| {
            folds
                .iter()
                .find(|fold| fold.close_line == caret_line && collapsed.contains(&fold.open_line))
                .map(|fold| fold.open_line)
        })
    }
}

/// A foldable multi-line JSON container inside a `.http` request body.
///
/// Both `open_line` and `close_line` are 0-based logical line indices, always satisfying
/// `close_line > open_line + 1` so collapsing hides at least one interior line while keeping
/// the closing delimiter line visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FoldRegion {
    pub open_line: usize,
    pub close_line: usize,
}

impl FoldRegion {
    /// Half-open logical line range hidden when this fold is collapsed.
    pub fn hidden_range(&self) -> Range<usize> {
        (self.open_line + 1)..self.close_line
    }

    /// Number of logical lines hidden when this fold is collapsed.
    pub fn hidden_line_count(&self) -> usize {
        self.close_line.saturating_sub(self.open_line + 1)
    }
}

/// Line-range summary of a single buffer edit, used to shift or unfold collapsed regions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineEditDelta {
    /// First 0-based logical line affected by the edit.
    pub start_line: usize,
    /// Last 0-based logical line covered by the removed byte range (pre-edit).
    pub old_end_line: usize,
    /// Last 0-based logical line covered by the replacement text (post-edit).
    pub new_end_line: usize,
}

impl LineEditDelta {
    /// Compute the line delta for replacing `range` with `replacement` against the **pre-edit**
    /// `line_index`.
    pub fn from_edit(line_index: &LineIndex, range: Range<usize>, replacement: &str) -> Self {
        let start_line = line_index.byte_to_line(range.start);
        let old_end_line = line_index.byte_to_line(range.end);
        let inserted_newlines = replacement.bytes().filter(|&b| b == b'\n').count();
        let new_end_line = start_line.saturating_add(inserted_newlines);
        Self {
            start_line,
            old_end_line,
            new_end_line,
        }
    }
}

/// Sorted, disjoint projection mapping between logical lines and visible display rows.
///
/// When no lines are hidden, all queries run in `O(1)` with zero heap allocations.
/// When folds are collapsed, queries run in `O(log C)` where `C` is the number of visible
/// top-level collapsed ranges.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FoldMap {
    line_count: usize,
    /// Sorted, strictly separated, non-empty hidden logical line ranges (`end <= line_count`).
    hidden_ranges: Vec<Range<usize>>,
    /// Prefix sums of hidden line counts (`hidden_prefix.len() == hidden_ranges.len() + 1`).
    hidden_prefix: Vec<usize>,
}

impl FoldMap {
    /// Construct an unfolded identity projection for `line_count` logical lines.
    pub fn empty(line_count: usize) -> Self {
        Self {
            line_count,
            hidden_ranges: Vec::new(),
            hidden_prefix: vec![0],
        }
    }

    /// Build a projection for `line_count` lines given all valid `folds` and the set of
    /// currently `collapsed` opener lines.
    ///
    /// Nested collapsed folds inside an already-collapsed ancestor are subsumed so
    /// `hidden_ranges` remain strictly disjoint and separated by at least one visible line.
    pub fn build(line_count: usize, folds: &[FoldRegion], collapsed: &BTreeSet<usize>) -> Self {
        if collapsed.is_empty() || folds.is_empty() || line_count == 0 {
            return Self::empty(line_count);
        }

        let mut hidden_ranges = Vec::new();
        let mut hidden_prefix = Vec::with_capacity(collapsed.len() + 1);
        hidden_prefix.push(0);
        let mut total_hidden = 0usize;
        let mut last_hidden_end = 0usize;

        for fold in folds {
            if !collapsed.contains(&fold.open_line) {
                continue;
            }
            if fold.open_line >= line_count {
                break;
            }
            // Skip folds whose opener line is already hidden by a collapsed ancestor.
            if last_hidden_end > 0 && fold.open_line < last_hidden_end {
                continue;
            }
            let start = fold.open_line + 1;
            let end = fold.close_line.min(line_count);
            if start >= end {
                continue;
            }
            total_hidden += end - start;
            hidden_ranges.push(start..end);
            hidden_prefix.push(total_hidden);
            last_hidden_end = end;
        }

        if hidden_ranges.is_empty() {
            return Self::empty(line_count);
        }

        Self {
            line_count,
            hidden_ranges,
            hidden_prefix,
        }
    }

    /// Returns `true` when zero logical lines are currently hidden.
    pub fn is_empty(&self) -> bool {
        self.hidden_ranges.is_empty()
    }

    /// Total number of logical lines represented by this map.
    pub fn line_count(&self) -> usize {
        self.line_count
    }

    /// Total number of visible display rows.
    pub fn visible_line_count(&self) -> usize {
        let hidden = self.hidden_prefix.last().copied().unwrap_or(0);
        self.line_count.saturating_sub(hidden)
    }

    /// Returns the sorted, disjoint hidden logical line ranges.
    pub fn hidden_ranges(&self) -> &[Range<usize>] {
        &self.hidden_ranges
    }

    /// Returns the opener line of the outermost collapsed fold hiding `logical_line`, if any.
    pub fn enclosing_collapsed_opener(&self, logical_line: usize) -> Option<usize> {
        if self.hidden_ranges.is_empty() || logical_line >= self.line_count {
            return None;
        }
        let idx = self
            .hidden_ranges
            .partition_point(|range| range.end <= logical_line);
        let range = self.hidden_ranges.get(idx)?;
        if range.start <= logical_line {
            Some(range.start.saturating_sub(1))
        } else {
            None
        }
    }

    /// Returns `true` when `logical_line` is currently hidden inside a collapsed fold.
    pub fn is_line_hidden(&self, logical_line: usize) -> bool {
        self.enclosing_collapsed_opener(logical_line).is_some()
    }

    /// Map a 0-based logical line index to its 0-based visible display row.
    ///
    /// If `logical_line` is hidden inside a collapsed fold, returns the display row of that
    /// fold's visible opener line.
    pub fn logical_to_display(&self, logical_line: usize) -> usize {
        if self.line_count == 0 {
            return 0;
        }
        let line = logical_line.min(self.line_count - 1);
        if self.hidden_ranges.is_empty() {
            return line;
        }
        let idx = self
            .hidden_ranges
            .partition_point(|range| range.end <= line);
        if let Some(range) = self.hidden_ranges.get(idx)
            && range.start <= line
        {
            let opener = range.start.saturating_sub(1);
            return opener.saturating_sub(self.hidden_prefix[idx]);
        }
        line.saturating_sub(self.hidden_prefix[idx])
    }

    /// Map a 0-based visible display row to its 0-based logical line index.
    pub fn display_to_logical(&self, display_row: usize) -> usize {
        let visible_count = self.visible_line_count();
        if visible_count == 0 {
            return 0;
        }
        let row = display_row.min(visible_count - 1);
        if self.hidden_ranges.is_empty() {
            return row;
        }
        // Binary search for the first hidden range whose preceding visible line count exceeds `row`.
        let mut lo = 0usize;
        let mut hi = self.hidden_ranges.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let visible_before = self.hidden_ranges[mid].start - self.hidden_prefix[mid];
            if visible_before <= row {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        (row + self.hidden_prefix[lo]).min(self.line_count.saturating_sub(1))
    }

    /// Fill `out` with the logical line indices corresponding to display rows
    /// `start_display..end_display` (clamped to `visible_line_count()`).
    pub fn visible_logical_lines(
        &self,
        start_display: usize,
        end_display: usize,
        out: &mut Vec<usize>,
    ) {
        out.clear();
        let visible_count = self.visible_line_count();
        let start = start_display.min(visible_count);
        let end = end_display.min(visible_count);
        if start >= end {
            return;
        }
        if self.hidden_ranges.is_empty() {
            out.extend(start..end);
            return;
        }
        out.reserve(end - start);
        let mut line = self.display_to_logical(start);
        let mut range_idx = self
            .hidden_ranges
            .partition_point(|range| range.end <= line);
        for _ in start..end {
            while let Some(range) = self.hidden_ranges.get(range_idx) {
                if range.start <= line && line < range.end {
                    line = range.end;
                    range_idx += 1;
                } else if range.end <= line {
                    range_idx += 1;
                } else {
                    break;
                }
            }
            if line >= self.line_count {
                break;
            }
            out.push(line);
            line += 1;
        }
    }
}

fn is_ignored_kind(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::String | TokenKind::Comment | TokenKind::Variable | TokenKind::MissingVariable
    )
}

/// Collect byte ranges of `.http` request bodies treated as JSON via [`HttpBlockScanner`].
fn json_body_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut active_body: Option<(usize, Option<bool>, bool)> = None;

    let mut flush = |start: usize, end: usize, is_json: Option<bool>, is_multipart: bool| {
        if start >= end || is_multipart || is_json != Some(true) {
            return;
        }
        let slice = &text[start..end];
        if parse_whole_body_file_directive(slice).is_some() {
            return;
        }
        ranges.push(start..end);
    };

    let mut scanner = HttpBlockScanner::new(text);
    while let Some((scanned, _)) = scanner.next_line() {
        match scanned.kind {
            HttpLineKind::Separator => {
                if let Some((start, is_json, is_mp)) = active_body.take() {
                    flush(start, scanned.offset, is_json, is_mp);
                }
            }
            HttpLineKind::BodySeparator => {
                active_body = Some((
                    scanned.offset + scanned.text.len(),
                    scanner.json_content_type(),
                    scanner.multipart_boundary().is_some(),
                ));
            }
            HttpLineKind::Body => {
                if let Some((_, is_json, is_mp)) = &mut active_body
                    && !*is_mp
                {
                    *is_json = scanner.body_is_json();
                }
            }
            HttpLineKind::RequestLine
            | HttpLineKind::Header
            | HttpLineKind::PreambleComment
            | HttpLineKind::PreambleVariable
            | HttpLineKind::PreambleBlank
            | HttpLineKind::HeaderComment
            | HttpLineKind::QueryContinuation => {}
        }
    }

    if let Some((start, is_json, is_mp)) = active_body {
        flush(start, text.len(), is_json, is_mp);
    }

    ranges
}

/// Compute all foldable multi-line JSON `{ ... }` and `[ ... ]` regions inside `.http`
/// request bodies, ignoring brackets inside strings, comments, and `{{...}}` placeholders.
///
/// Returned regions are sorted ascending by `open_line` with at most one region per
/// `open_line` (the outermost container opened on that line).
pub fn compute_http_json_folds(
    text: &str,
    line_index: &LineIndex,
    spans: &[Span],
) -> Vec<FoldRegion> {
    let body_ranges = json_body_ranges(text);
    if body_ranges.is_empty() {
        return Vec::new();
    }

    let bytes = text.as_bytes();
    let mut best_by_open: BTreeMap<usize, usize> = BTreeMap::new();
    let mut stack: Vec<(usize, u8)> = Vec::new();

    for body_range in body_ranges {
        stack.clear();
        let mut i = body_range.start;
        let mut span_idx = spans.partition_point(|span| span.range.end <= i);

        while i < body_range.end {
            while let Some(span) = spans.get(span_idx) {
                if span.range.end <= i {
                    span_idx += 1;
                } else {
                    break;
                }
            }
            if let Some(span) = spans.get(span_idx)
                && span.range.start <= i
                && i < span.range.end
                && is_ignored_kind(span.kind)
            {
                i = span.range.end.min(body_range.end);
                span_idx += 1;
                continue;
            }

            let b = bytes[i];
            match b {
                b'{' | b'[' => stack.push((i, b)),
                b'}' | b']' => {
                    let expected = if b == b'}' { b'{' } else { b'[' };
                    if let Some(&(open_byte, open_ch)) = stack.last()
                        && open_ch == expected
                    {
                        stack.pop();
                        let open_line = line_index.byte_to_line(open_byte);
                        let close_line = line_index.byte_to_line(i);
                        if close_line > open_line + 1 {
                            best_by_open
                                .entry(open_line)
                                .and_modify(|existing| *existing = (*existing).max(close_line))
                                .or_insert(close_line);
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    best_by_open
        .into_iter()
        .map(|(open_line, close_line)| FoldRegion {
            open_line,
            close_line,
        })
        .collect()
}

/// Find the innermost foldable region enclosing `line` (`open_line <= line <= close_line`).
pub fn enclosing_fold_at_line(folds: &[FoldRegion], line: usize) -> Option<FoldRegion> {
    folds
        .iter()
        .copied()
        .filter(|fold| fold.open_line <= line && line <= fold.close_line)
        .min_by_key(|fold| fold.close_line - fold.open_line)
}

/// Determine the "Collapse JSON" target opener lines, reusing [`partition_folds`]:
/// for each top-level fold, collapses its nested folds when any exist, otherwise the
/// top-level fold itself, so one request body's nesting never affects another's.
pub fn collapse_all_targets(folds: &[FoldRegion]) -> Vec<usize> {
    let map: HashMap<usize, usize> = folds
        .iter()
        .map(|fold| (fold.open_line, fold.close_line))
        .collect();
    let (top, nested) = partition_folds(&map);
    let mut targets: Vec<usize> = top
        .into_iter()
        .filter(|open| {
            let close = map[open];
            !nested.iter().any(|inner| open < inner && *inner < close)
        })
        .collect();
    targets.extend(nested);
    targets.sort_unstable();
    targets
}

/// Shift or unfold `collapsed` opener lines in response to `delta`.
///
/// Any collapsed fold whose hidden interior (or opener-to-closer span when lines are
/// inserted/removed across it) intersects the edited line range is unfolded so the user
/// never edits blindly inside hidden text. Openers strictly below `delta.old_end_line`
/// shift by `delta.new_end_line - delta.old_end_line`.
pub fn adjust_collapsed_lines_for_edit(
    collapsed: &mut BTreeSet<usize>,
    prev_folds: &[FoldRegion],
    delta: LineEditDelta,
) {
    if collapsed.is_empty() {
        return;
    }
    let line_shift = delta.new_end_line as isize - delta.old_end_line as isize;
    let fold_by_open: HashMap<usize, FoldRegion> = prev_folds
        .iter()
        .copied()
        .map(|fold| (fold.open_line, fold))
        .collect();

    let mut updated = BTreeSet::new();
    for &open_line in collapsed.iter() {
        let Some(fold) = fold_by_open.get(&open_line).copied() else {
            continue;
        };
        if delta.old_end_line < fold.open_line {
            if line_shift != 0 {
                let shifted = open_line as isize + line_shift;
                if shifted >= 0 {
                    updated.insert(shifted as usize);
                }
            } else {
                updated.insert(open_line);
            }
        } else if delta.start_line > fold.close_line {
            updated.insert(open_line);
        } else if delta.start_line == fold.open_line
            && delta.old_end_line == fold.open_line
            && delta.new_end_line == fold.open_line
        {
            // Single-line edit on the opener line itself (e.g. renaming key): keep collapsed.
            // If the `{`/`[` was deleted, `sync_folds` will prune it immediately afterward.
            updated.insert(open_line);
        } else if delta.start_line == fold.close_line
            && delta.old_end_line == fold.close_line
            && delta.new_end_line == fold.close_line
        {
            // Single-line edit on the visible closing line itself: keep collapsed.
            updated.insert(open_line);
        }
        // Otherwise the edit touches the hidden interior or crosses a fold boundary: unfold.
    }
    *collapsed = updated;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::highlight::http_spans_with_responses;

    fn folds_for(text: &str) -> Vec<FoldRegion> {
        let line_index = LineIndex::from_text(text);
        let spans = http_spans_with_responses(text, None, None);
        compute_http_json_folds(text, &line_index, &spans)
    }

    #[test]
    fn detects_nested_json_folds_and_ignores_single_line_and_strings() {
        let text = "\
POST https://api.test/users
Content-Type: application/json

{
  \"name\": \"{{user_name}}\",
  \"brace_text\": \"} { ] [\",
  \"empty\": {},
  \"single\": {\"a\": 1},
  \"profile\": {
    \"role\": \"admin\",
    \"tags\": [
      \"one\",
      \"two\"
    ]
  }
}
";
        let folds = folds_for(text);
        assert_eq!(
            folds,
            vec![
                FoldRegion {
                    open_line: 3,
                    close_line: 15
                },
                FoldRegion {
                    open_line: 8,
                    close_line: 14
                },
                FoldRegion {
                    open_line: 10,
                    close_line: 13
                },
            ]
        );
        assert_eq!(folds[0].hidden_range(), 4..15);
        assert_eq!(folds[0].hidden_line_count(), 11);
        assert_eq!(collapse_all_targets(&folds), vec![8, 10]);
        assert_eq!(
            enclosing_fold_at_line(&folds, 11),
            Some(FoldRegion {
                open_line: 10,
                close_line: 13
            })
        );
    }

    #[test]
    fn collapse_targets_are_chosen_per_top_level_fold() {
        let folds = [(0, 6), (1, 4), (10, 14)].map(|(open_line, close_line)| FoldRegion {
            open_line,
            close_line,
        });
        assert_eq!(collapse_all_targets(&folds), vec![1, 10]);
    }

    #[test]
    fn ignores_non_json_multipart_and_file_directive_bodies() {
        let text = "\
### Plain text
POST https://api.test/text
Content-Type: text/plain

{
  not json
}

### Multipart
POST https://api.test/upload
Content-Type: multipart/form-data; boundary=b

--b
Content-Disposition: form-data; name=\"meta\"

{
  \"a\": 1
}
--b--

### File directive
POST https://api.test/file
Content-Type: application/json

<@ ./payload.json

### Sniffed JSON
POST https://api.test/sniff

[
  1,
  2
]
";
        let folds = folds_for(text);
        // Only the sniffed JSON array (lines 29..32) should produce a fold.
        assert_eq!(
            folds,
            vec![FoldRegion {
                open_line: 29,
                close_line: 32
            }]
        );
    }

    #[test]
    fn handles_shared_closing_opening_line_and_unclosed_outer_json() {
        let shared = "\
POST https://api.test/items

[
  {
    \"a\": 1
  }, {
    \"b\": 2
  }
]
";
        let folds = folds_for(shared);
        assert_eq!(
            folds,
            vec![
                FoldRegion {
                    open_line: 2,
                    close_line: 8
                },
                FoldRegion {
                    open_line: 3,
                    close_line: 5
                },
                FoldRegion {
                    open_line: 5,
                    close_line: 7
                },
            ]
        );
        // Collapsing line 3 hides only line 4, keeping line 5 (`}, {`) visible.
        let collapsed = BTreeSet::from([3]);
        let map = FoldMap::build(10, &folds, &collapsed);
        assert!(!map.is_line_hidden(5));
        assert!(map.is_line_hidden(4));

        // Unclosed outer `{` still allows valid inner `{ ... }` to fold.
        let partial = "\
POST https://api.test/wip

{
  \"ok\": {
    \"x\": 1
  }
";
        assert_eq!(
            folds_for(partial),
            vec![FoldRegion {
                open_line: 3,
                close_line: 5
            }]
        );
    }

    #[test]
    fn shift_and_unfold_on_edits() {
        let folds = vec![
            FoldRegion {
                open_line: 3,
                close_line: 8,
            },
            FoldRegion {
                open_line: 12,
                close_line: 16,
            },
        ];

        // Inserting 2 lines above shifts both folds down by 2.
        let mut collapsed = BTreeSet::from([3, 12]);
        adjust_collapsed_lines_for_edit(
            &mut collapsed,
            &folds,
            LineEditDelta {
                start_line: 1,
                old_end_line: 1,
                new_end_line: 3,
            },
        );
        assert_eq!(collapsed, BTreeSet::from([5, 14]));

        // Single-line edit on the opener or closing line keeps the fold collapsed.
        let mut collapsed = BTreeSet::from([3, 12]);
        adjust_collapsed_lines_for_edit(
            &mut collapsed,
            &folds,
            LineEditDelta {
                start_line: 3,
                old_end_line: 3,
                new_end_line: 3,
            },
        );
        adjust_collapsed_lines_for_edit(
            &mut collapsed,
            &folds,
            LineEditDelta {
                start_line: 8,
                old_end_line: 8,
                new_end_line: 8,
            },
        );
        assert_eq!(collapsed, BTreeSet::from([3, 12]));

        // Editing inside hidden interior unfolds only the affected fold.
        let mut collapsed = BTreeSet::from([3, 12]);
        adjust_collapsed_lines_for_edit(
            &mut collapsed,
            &folds,
            LineEditDelta {
                start_line: 5,
                old_end_line: 5,
                new_end_line: 6,
            },
        );
        assert_eq!(collapsed, BTreeSet::from([13]));
    }

    #[test]
    fn fold_map_subsumes_nested_collapsed_folds() {
        let folds = vec![
            FoldRegion {
                open_line: 0,
                close_line: 9,
            },
            FoldRegion {
                open_line: 2,
                close_line: 5,
            },
        ];
        let collapsed = BTreeSet::from([0, 2]);
        let map = FoldMap::build(10, &folds, &collapsed);
        assert_eq!(map.hidden_ranges(), std::slice::from_ref(&(1..9)));
        assert_eq!(map.visible_line_count(), 2);
        let mut visible = Vec::new();
        map.visible_logical_lines(0, 10, &mut visible);
        assert_eq!(visible, vec![0, 9]);
        assert_eq!(map.enclosing_collapsed_opener(4), Some(0));
        assert_eq!(map.logical_to_display(4), 0);
        assert_eq!(map.logical_to_display(9), 1);
        assert_eq!(map.display_to_logical(0), 0);
        assert_eq!(map.display_to_logical(1), 9);
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn fold_map_round_trips_and_maintains_disjoint_ranges(
                line_count in 1usize..64,
                raw_folds in prop::collection::vec((0usize..64, 0usize..64), 0..16),
                collapsed_mask in prop::collection::vec(0usize..64, 0..16),
            ) {
                let mut by_open: BTreeMap<usize, usize> = BTreeMap::new();
                for (a, b) in raw_folds {
                    let (open, close) = if a <= b { (a, b) } else { (b, a) };
                    if close < line_count && close > open + 1 {
                        by_open
                            .entry(open)
                            .and_modify(|c| *c = (*c).max(close))
                            .or_insert(close);
                    }
                }
                let folds: Vec<FoldRegion> = by_open
                    .into_iter()
                    .map(|(open_line, close_line)| FoldRegion { open_line, close_line })
                    .collect();
                let collapsed: BTreeSet<usize> = collapsed_mask.into_iter().collect();
                let map = FoldMap::build(line_count, &folds, &collapsed);

                // Hidden ranges are non-empty, bounded, strictly separated by >= 1 visible line.
                let mut prev_end = None::<usize>;
                for r in map.hidden_ranges() {
                    prop_assert!(r.start < r.end);
                    prop_assert!(r.end <= line_count);
                    if let Some(pe) = prev_end {
                        prop_assert!(r.start > pe);
                    }
                    prev_end = Some(r.end);
                }

                // Exact round-trip over every visible row.
                let vis_count = map.visible_line_count();
                prop_assert!(vis_count >= 1 && vis_count <= line_count);
                let mut all_visible = Vec::new();
                map.visible_logical_lines(0, vis_count, &mut all_visible);
                prop_assert_eq!(all_visible.len(), vis_count);
                for (display_row, &logical) in all_visible.iter().enumerate() {
                    prop_assert!(!map.is_line_hidden(logical));
                    prop_assert_eq!(map.display_to_logical(display_row), logical);
                    prop_assert_eq!(map.logical_to_display(logical), display_row);
                }
                // Hidden lines map to a visible enclosing opener.
                for line in 0..line_count {
                    if let Some(opener) = map.enclosing_collapsed_opener(line) {
                        prop_assert!(opener < line);
                        prop_assert!(!map.is_line_hidden(opener));
                        prop_assert_eq!(
                            map.logical_to_display(line),
                            map.logical_to_display(opener)
                        );
                    }
                }
            }
        }
    }
}
