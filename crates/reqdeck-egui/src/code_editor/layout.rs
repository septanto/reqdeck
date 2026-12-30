use crate::code_editor::galley_cache::{LineGalleyCache, LineShapeStyle, quantize_wrap_width};
use crate::theme::code_line_height;
use eframe::egui::{self, FontId};
use reqdeck_core::{
    code_editor::{FoldMap, LineIndex, Selection, byte_to_char_index, char_index_to_byte},
    editor::SyntaxKind,
};
use std::ops::Range;

/// Horizontal padding inside the editor text area (left of first character).
pub const TEXT_LEFT_PAD: f32 = 4.0;
/// Right padding inside the gutter before the text.
pub const GUTTER_RIGHT_PAD: f32 = 8.0;
/// Left padding inside the gutter.
pub const GUTTER_LEFT_PAD: f32 = 22.0;
/// Extra width reserved inside the gutter for per-line clickable action icons.
pub const GUTTER_ACTION_WIDTH: f32 = 20.0;

/// Line numbers are set slightly smaller than the code they label.
pub fn gutter_number_font(font: &FontId) -> FontId {
    FontId::new((font.size - 2.0).max(9.0), font.family.clone())
}

/// Per-line height table with prefix sums for wrapped virtualized scrolling.
///
/// Unwrapped mode does not need this table (every line has constant `row_height`).
#[derive(Clone, Debug, Default)]
pub struct LineHeightTable {
    heights: Vec<f32>,
    prefix_y: Vec<f32>,
    prefix_dirty: bool,
    visible_lines_cache: Vec<usize>,
    visible_prefix_y: Vec<f32>,
    visible_prefix_dirty: bool,
    last_hidden_ranges: Vec<Range<usize>>,
    buffer_rev: Option<u64>,
    row_height_bits: u32,
    wrap_width_bits: u32,
    char_width_bits: u32,
}

impl LineHeightTable {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Ensure the table is initialized for `(text, line_index, buffer_rev, wrap_width, row_height, char_width)`.
    pub fn sync(
        &mut self,
        text: &str,
        line_index: &LineIndex,
        buffer_rev: u64,
        wrap_width: f32,
        row_height: f32,
        char_width: f32,
    ) {
        let wrap_q = quantize_wrap_width(wrap_width);
        let row_bits = row_height.to_bits();
        let wrap_bits = wrap_q.to_bits();
        let char_bits = char_width.to_bits();

        let style_matches = self.row_height_bits == row_bits
            && self.wrap_width_bits == wrap_bits
            && self.char_width_bits == char_bits;

        if self.buffer_rev == Some(buffer_rev)
            && self.heights.len() == line_index.line_count()
            && style_matches
        {
            self.ensure_prefix();
            return;
        }

        // Preserve already-measured line heights when typing/editing without changing line count;
        // visible edited lines will immediately refine their own height via `update_measured`.
        if self.buffer_rev.is_some()
            && self.heights.len() == line_index.line_count()
            && style_matches
        {
            self.buffer_rev = Some(buffer_rev);
            self.ensure_prefix();
            return;
        }

        let cols = (wrap_q / char_width.max(1.0)).floor().max(1.0) as usize;
        let line_count = line_index.line_count();
        self.heights.clear();
        self.heights.reserve(line_count);
        for line in 0..line_count {
            let content = line_index.line_content_range(text, line);
            // Fast upper-bound byte estimate (exact for ASCII, conservative for UTF-8).
            let len = content.len();
            let est_rows = if len == 0 { 1 } else { len.div_ceil(cols) };
            self.heights.push(est_rows as f32 * row_height);
        }
        self.buffer_rev = Some(buffer_rev);
        self.row_height_bits = row_bits;
        self.wrap_width_bits = wrap_bits;
        self.char_width_bits = char_bits;
        self.prefix_dirty = true;
        self.visible_prefix_dirty = true;
        self.ensure_prefix();
    }

    /// Update a line's exact measured height, marking the prefix table dirty if it changed.
    pub fn update_measured(&mut self, line: usize, exact_height: f32) {
        let Some(slot) = self.heights.get_mut(line) else {
            return;
        };
        if (exact_height - *slot).abs() > 0.05 {
            *slot = exact_height;
            self.prefix_dirty = true;
            self.visible_prefix_dirty = true;
        }
    }

    pub fn ensure_prefix(&mut self) {
        if !self.prefix_dirty && self.prefix_y.len() == self.heights.len() + 1 {
            return;
        }
        self.prefix_y.clear();
        self.prefix_y.reserve(self.heights.len() + 1);
        let mut acc = 0.0_f32;
        self.prefix_y.push(0.0);
        for &h in &self.heights {
            acc += h;
            self.prefix_y.push(acc);
        }
        self.prefix_dirty = false;
    }

    fn ensure_visible_prefix(&mut self, fold_map: &FoldMap) {
        if fold_map.is_empty() {
            if !self.visible_lines_cache.is_empty() {
                self.visible_lines_cache.clear();
                self.visible_prefix_y.clear();
                self.last_hidden_ranges.clear();
                self.visible_prefix_dirty = false;
            }
            self.ensure_prefix();
            return;
        }
        let expected_len = fold_map.visible_line_count() + 1;
        if !self.visible_prefix_dirty
            && self.visible_prefix_y.len() == expected_len
            && self.last_hidden_ranges == fold_map.hidden_ranges()
        {
            return;
        }
        fold_map.visible_logical_lines(
            0,
            fold_map.visible_line_count(),
            &mut self.visible_lines_cache,
        );
        self.visible_prefix_y.clear();
        self.visible_prefix_y
            .reserve(self.visible_lines_cache.len() + 1);
        let mut acc = 0.0_f32;
        self.visible_prefix_y.push(0.0);
        for &line in &self.visible_lines_cache {
            acc += self.heights.get(line).copied().unwrap_or(0.0);
            self.visible_prefix_y.push(acc);
        }
        self.last_hidden_ranges.clear();
        self.last_hidden_ranges
            .extend(fold_map.hidden_ranges().iter().cloned());
        self.visible_prefix_dirty = false;
    }

    pub fn total_height(&mut self, fold_map: &FoldMap) -> f32 {
        if fold_map.is_empty() {
            self.ensure_prefix();
            self.prefix_y.last().copied().unwrap_or(0.0)
        } else {
            self.ensure_visible_prefix(fold_map);
            self.visible_prefix_y.last().copied().unwrap_or(0.0)
        }
    }

    pub fn line_top(&mut self, line: usize, fold_map: &FoldMap) -> f32 {
        if fold_map.is_empty() {
            self.ensure_prefix();
            return self
                .prefix_y
                .get(line)
                .copied()
                .unwrap_or_else(|| self.prefix_y.last().copied().unwrap_or(0.0));
        }
        self.ensure_visible_prefix(fold_map);
        let display_row = fold_map.logical_to_display(line);
        self.visible_prefix_y
            .get(display_row)
            .copied()
            .unwrap_or_else(|| self.visible_prefix_y.last().copied().unwrap_or(0.0))
    }

    pub fn line_height(&self, line: usize) -> f32 {
        self.heights.get(line).copied().unwrap_or(0.0)
    }

    /// Map a local Y coordinate (`0.0` = top of display row 0) to its 0-based logical line index.
    pub fn line_at_y(&mut self, y: f32, fold_map: &FoldMap) -> usize {
        if fold_map.is_empty() {
            self.ensure_prefix();
            let line_count = self.heights.len();
            if line_count == 0 || y <= 0.0 {
                return 0;
            }
            let idx = self.prefix_y.partition_point(|&top| top <= y);
            return idx.saturating_sub(1).min(line_count - 1);
        }
        self.ensure_visible_prefix(fold_map);
        let vis_count = self.visible_lines_cache.len();
        if vis_count == 0 || y <= 0.0 {
            return 0;
        }
        let idx = self.visible_prefix_y.partition_point(|&top| top <= y);
        let display_row = idx.saturating_sub(1).min(vis_count - 1);
        self.visible_lines_cache[display_row]
    }

    /// Fill `out` with the logical lines overlapping `[y_min, y_max]` in display order.
    pub fn visible_lines(
        &mut self,
        y_min: f32,
        y_max: f32,
        fold_map: &FoldMap,
        out: &mut Vec<usize>,
    ) {
        out.clear();
        if fold_map.is_empty() {
            self.ensure_prefix();
            let line_count = self.heights.len();
            if line_count == 0 || y_max <= 0.0 {
                return;
            }
            let start = self.line_at_y(y_min.max(0.0), fold_map);
            let end_inclusive = self.line_at_y(y_max.max(0.0), fold_map);
            out.extend(start..(end_inclusive + 1).min(line_count));
            return;
        }
        self.ensure_visible_prefix(fold_map);
        let vis_count = self.visible_lines_cache.len();
        if vis_count == 0 || y_max <= 0.0 {
            return;
        }
        let start_idx = self
            .visible_prefix_y
            .partition_point(|&top| top <= y_min.max(0.0))
            .saturating_sub(1)
            .min(vis_count - 1);
        let end_idx = (self
            .visible_prefix_y
            .partition_point(|&top| top <= y_max.max(0.0))
            .saturating_sub(1)
            .min(vis_count - 1))
            + 1;
        out.extend_from_slice(&self.visible_lines_cache[start_idx..end_idx.min(vis_count)]);
    }
}

/// Height of one unwrapped code row in `font`.
pub fn code_row_height(font: &FontId) -> f32 {
    code_line_height(font).max(14.0)
}

/// Inputs for computing per-frame [`EditorMetrics`].
#[derive(Clone, Copy)]
pub struct EditorMetricsInput<'a> {
    pub font: &'a FontId,
    pub line_count: usize,
    pub first_line_number: usize,
    pub min_gutter_digits: usize,
    pub show_line_numbers: bool,
    pub has_gutter_actions: bool,
    pub word_wrap: bool,
    pub available_width: f32,
    pub max_unwrapped_width: f32,
}

/// Geometry metrics for a single frame of the retained code editor.
#[derive(Clone, Copy, Debug)]
pub struct EditorMetrics {
    pub row_height: f32,
    pub char_width: f32,
    pub gutter_width: f32,
    pub gutter_action_width: f32,
    pub text_x_offset: f32,
    pub wrap_width: Option<f32>,
    pub total_height: f32,
    pub content_width: f32,
    pub line_count: usize,
    pub first_line_number: usize,
}

impl EditorMetrics {
    pub fn compute(
        ui: &egui::Ui,
        input: &EditorMetricsInput<'_>,
        height_table: Option<&mut LineHeightTable>,
        fold_map: &FoldMap,
    ) -> Self {
        let &EditorMetricsInput {
            font,
            line_count,
            first_line_number,
            min_gutter_digits,
            show_line_numbers,
            has_gutter_actions,
            word_wrap,
            available_width,
            max_unwrapped_width,
        } = input;
        let row_height = code_row_height(font);
        let number_font = gutter_number_font(font);
        let (char_width, digit_width) = ui.fonts_mut(|fonts| {
            (
                fonts.glyph_width(font, '0').max(6.0),
                fonts.glyph_width(&number_font, '0').max(5.0),
            )
        });

        let gutter_action_width = if show_line_numbers && has_gutter_actions {
            GUTTER_ACTION_WIDTH
        } else {
            0.0
        };
        let gutter_width = if show_line_numbers {
            let max_line = first_line_number + line_count.saturating_sub(1);
            let digits = (max_line.max(1).ilog10() as usize + 1).max(min_gutter_digits);
            digit_width * digits as f32 + GUTTER_LEFT_PAD + GUTTER_RIGHT_PAD + gutter_action_width
        } else {
            0.0
        };

        let text_x_offset = gutter_width + TEXT_LEFT_PAD;
        let text_viewport_width = (available_width - text_x_offset - TEXT_LEFT_PAD).max(40.0);
        let wrap_width = word_wrap.then(|| quantize_wrap_width(text_viewport_width));

        let visible_count = if fold_map.is_empty() {
            line_count
        } else {
            fold_map.visible_line_count()
        };
        let total_height = if let Some(table) = height_table.filter(|_| word_wrap) {
            table.total_height(fold_map).max(row_height)
        } else {
            (visible_count.max(1) as f32) * row_height
        };

        let content_width = if word_wrap {
            available_width.max(text_x_offset + 40.0)
        } else {
            (text_x_offset + max_unwrapped_width + TEXT_LEFT_PAD * 2.0).max(available_width)
        };

        Self {
            row_height,
            char_width,
            gutter_width,
            gutter_action_width,
            text_x_offset,
            wrap_width,
            total_height,
            content_width,
            line_count,
            first_line_number,
        }
    }

    pub fn line_top(
        &self,
        line: usize,
        height_table: Option<&mut LineHeightTable>,
        fold_map: &FoldMap,
    ) -> f32 {
        if self.wrap_width.is_some()
            && let Some(table) = height_table
        {
            table.line_top(line, fold_map)
        } else if fold_map.is_empty() {
            line as f32 * self.row_height
        } else {
            fold_map.logical_to_display(line) as f32 * self.row_height
        }
    }

    pub fn line_height(&self, line: usize, height_table: Option<&LineHeightTable>) -> f32 {
        if self.wrap_width.is_some()
            && let Some(table) = height_table
        {
            table.line_height(line).max(self.row_height)
        } else {
            self.row_height
        }
    }

    pub fn line_at_y(
        &self,
        local_y: f32,
        height_table: Option<&mut LineHeightTable>,
        fold_map: &FoldMap,
    ) -> usize {
        if self.line_count == 0 || local_y <= 0.0 {
            return 0;
        }
        if self.wrap_width.is_some()
            && let Some(table) = height_table
        {
            table.line_at_y(local_y, fold_map)
        } else if fold_map.is_empty() {
            ((local_y / self.row_height).floor() as usize).min(self.line_count - 1)
        } else {
            let visible_count = fold_map.visible_line_count();
            let display_row =
                ((local_y / self.row_height).floor() as usize).min(visible_count.saturating_sub(1));
            fold_map.display_to_logical(display_row)
        }
    }

    pub fn visible_lines(
        &self,
        local_y_min: f32,
        local_y_max: f32,
        height_table: Option<&mut LineHeightTable>,
        fold_map: &FoldMap,
        out: &mut Vec<usize>,
    ) {
        out.clear();
        if self.line_count == 0 || local_y_max <= 0.0 {
            return;
        }
        if self.wrap_width.is_some()
            && let Some(table) = height_table
        {
            table.visible_lines(local_y_min, local_y_max, fold_map, out);
            return;
        }
        let visible_count = if fold_map.is_empty() {
            self.line_count
        } else {
            fold_map.visible_line_count()
        };
        if visible_count == 0 {
            return;
        }
        let start = ((local_y_min.max(0.0) / self.row_height).floor() as usize)
            .min(visible_count.saturating_sub(1));
        let end = ((local_y_max.max(0.0) / self.row_height).ceil() as usize + 1).min(visible_count);
        fold_map.visible_logical_lines(start, end, out);
    }
}

/// Parameters shared by hit-testing and coordinate mapping helpers.
pub struct LayoutQuery<'a> {
    pub text: &'a str,
    pub line_index: &'a LineIndex,
    pub fold_map: &'a FoldMap,
    pub font: &'a FontId,
    pub dark: bool,
    pub syntax: SyntaxKind,
    pub metrics: &'a EditorMetrics,
    pub origin: egui::Pos2,
}

impl<'a> LayoutQuery<'a> {
    pub(crate) fn shape_style(&self) -> LineShapeStyle<'a> {
        LineShapeStyle {
            font: self.font,
            dark: self.dark,
            wrap_width: self.metrics.wrap_width,
            syntax: self.syntax,
        }
    }
}

/// Map a screen-space pointer position to the nearest valid UTF-8 byte offset in `text`.
/// Only shapes/queries the single logical line under `pos.y`.
pub fn pos_to_byte(
    ui: &egui::Ui,
    query: &LayoutQuery<'_>,
    cache: &mut LineGalleyCache,
    mut height_table: Option<&mut LineHeightTable>,
    pos: egui::Pos2,
) -> usize {
    if query.text.is_empty() {
        return 0;
    }
    let local_y = pos.y - query.origin.y;
    let line = query
        .metrics
        .line_at_y(local_y, height_table.as_deref_mut(), query.fold_map);
    let line_top = query.metrics.line_top(line, height_table, query.fold_map);
    let content = query.line_index.line_content_range(query.text, line);
    if content.is_empty() {
        return content.start;
    }

    let cached = cache.get_or_shape(ui, query.text, content.clone(), query.shape_style());
    let local_pos = egui::vec2(
        (pos.x - (query.origin.x + query.metrics.text_x_offset)).max(0.0),
        (local_y - line_top).max(0.0),
    );
    let char_col = usize::from(cached.galley.cursor_from_pos(local_pos).index);
    let rel_byte = char_index_to_byte(&query.text[content.clone()], char_col);
    content.start + rel_byte
}

/// Map a screen-space pointer position to the byte offset *strictly inside* a visible character,
/// returning `None` if the pointer is in the gutter, past the end of the line, or outside content.
pub fn hovered_byte_at_pos(
    ui: &egui::Ui,
    query: &LayoutQuery<'_>,
    cache: &mut LineGalleyCache,
    mut height_table: Option<&mut LineHeightTable>,
    pos: egui::Pos2,
) -> Option<usize> {
    let text_x = query.origin.x + query.metrics.text_x_offset;
    if pos.x < text_x || pos.y < query.origin.y {
        return None;
    }
    let local_y = pos.y - query.origin.y;
    if local_y >= query.metrics.total_height {
        return None;
    }
    let line = query
        .metrics
        .line_at_y(local_y, height_table.as_deref_mut(), query.fold_map);
    let line_top = query.metrics.line_top(line, height_table, query.fold_map);
    let content = query.line_index.line_content_range(query.text, line);
    if content.is_empty() {
        return None;
    }

    let cached = cache.get_or_shape(ui, query.text, content.clone(), query.shape_style());
    let local_x = pos.x - text_x;
    let rel_y = local_y - line_top;
    if rel_y < 0.0
        || rel_y > cached.height
        || local_x > cached.width + query.metrics.char_width * 0.5
    {
        return None;
    }

    let char_col = usize::from(
        cached
            .galley
            .cursor_from_pos(egui::vec2(local_x, rel_y))
            .index,
    );
    let line_str = &query.text[content.clone()];
    let rel_byte = char_index_to_byte(line_str, char_col);
    if rel_byte >= line_str.len() {
        // Pointer is right at the trailing edge of the last char; snap to the last char start.
        let last_start = line_str.char_indices().next_back().map(|(i, _)| i)?;
        Some(content.start + last_start)
    } else {
        Some(content.start + rel_byte)
    }
}

/// Compute the screen-space caret rectangle for `byte` (width ~1.5pt, height = visual row height).
pub fn byte_to_rect(
    ui: &egui::Ui,
    query: &LayoutQuery<'_>,
    cache: &mut LineGalleyCache,
    height_table: Option<&mut LineHeightTable>,
    byte: usize,
) -> egui::Rect {
    let raw_line = query.line_index.byte_to_line(byte);
    let (line, byte) = if let Some(opener) = query.fold_map.enclosing_collapsed_opener(raw_line) {
        (
            opener,
            query.line_index.line_content_range(query.text, opener).end,
        )
    } else {
        (raw_line, byte)
    };
    let line_top = query.metrics.line_top(line, height_table, query.fold_map);
    let text_x = query.origin.x + query.metrics.text_x_offset;
    let content = query.line_index.line_content_range(query.text, line);

    if content.is_empty() {
        return egui::Rect::from_min_size(
            egui::pos2(text_x, query.origin.y + line_top),
            egui::vec2(1.5, query.metrics.row_height),
        );
    }

    let cached = cache.get_or_shape(ui, query.text, content.clone(), query.shape_style());
    let rel_byte = byte.saturating_sub(content.start).min(content.len());
    let char_col = byte_to_char_index(&query.text[content], rel_byte);
    let local_rect = cached
        .galley
        .pos_from_cursor(egui::text::CCursor::new(char_col));
    let min = egui::pos2(
        text_x + local_rect.min.x,
        query.origin.y + line_top + local_rect.min.y,
    );
    let height = local_rect.height().max(query.metrics.row_height);
    egui::Rect::from_min_size(min, egui::vec2(local_rect.width().max(1.5), height))
}

/// Compute screen-space selection rectangles for `selection` restricted to `visible_lines`.
pub fn selection_rects(
    ui: &egui::Ui,
    query: &LayoutQuery<'_>,
    cache: &mut LineGalleyCache,
    mut height_table: Option<&mut LineHeightTable>,
    selection: Selection,
    visible_lines: &[usize],
) -> Vec<egui::Rect> {
    let sel = selection.clamp(query.text);
    if sel.is_empty() || visible_lines.is_empty() {
        return Vec::new();
    }
    let sel_range = sel.range();
    let sel_start_line = query.line_index.byte_to_line(sel_range.start);
    let sel_end_line = query.line_index.byte_to_line(sel_range.end);

    let text_x = query.origin.x + query.metrics.text_x_offset;
    let mut rects = Vec::new();

    for &line in visible_lines {
        if line < sel_start_line || line > sel_end_line {
            continue;
        }
        let content = query.line_index.line_content_range(query.text, line);
        let line_top = query
            .metrics
            .line_top(line, height_table.as_deref_mut(), query.fold_map);
        let line_origin = egui::pos2(text_x, query.origin.y + line_top);

        let local_start_byte = sel_range
            .start
            .saturating_sub(content.start)
            .min(content.len());
        let local_end_byte = sel_range
            .end
            .saturating_sub(content.start)
            .min(content.len());
        let extends_past_newline = sel_range.end > content.end && line < sel_end_line;

        if content.is_empty() {
            if extends_past_newline {
                rects.push(egui::Rect::from_min_size(
                    line_origin,
                    egui::vec2(query.metrics.char_width * 0.6, query.metrics.row_height),
                ));
            }
            continue;
        }

        let cached = cache.get_or_shape(ui, query.text, content.clone(), query.shape_style());
        let line_str = &query.text[content];
        let start_col = byte_to_char_index(line_str, local_start_byte);
        let end_col = byte_to_char_index(line_str, local_end_byte);

        // Walk the visual rows of this line's galley so wrapped lines highlight cleanly per row.
        let mut row_char_start = 0usize;
        for (row_idx, row) in cached.galley.rows.iter().enumerate() {
            let row_chars = row.char_count_including_newline().0;
            let row_char_end = row_char_start + row_chars;
            let is_last_row = row_idx + 1 == cached.galley.rows.len();

            if end_col >= row_char_start && start_col <= row_char_end {
                let seg_start = start_col.max(row_char_start);
                let seg_end = end_col.min(row_char_end);

                if seg_start < seg_end || (is_last_row && extends_past_newline) {
                    let min_x = row.x_offset(egui::text::CharIndex(seg_start - row_char_start));
                    let mut max_x = row.x_offset(egui::text::CharIndex(seg_end - row_char_start));
                    if is_last_row && extends_past_newline {
                        max_x += query.metrics.char_width * 0.6;
                    }
                    let row_rect = row.rect();
                    if max_x > min_x {
                        rects.push(egui::Rect::from_min_max(
                            egui::pos2(line_origin.x + min_x, line_origin.y + row_rect.top()),
                            egui::pos2(line_origin.x + max_x, line_origin.y + row_rect.bottom()),
                        ));
                    }
                }
            }

            row_char_start = row_char_end;
        }
    }

    rects
}
