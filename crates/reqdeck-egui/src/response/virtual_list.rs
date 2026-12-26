use crate::{
    icons,
    theme::{self, Palette},
};
use eframe::egui::{self, CornerRadius, FontId, Sense, Vec2};
use std::ops::Range;

/// Monospace character advance width for layout and column-width calculations.
pub(super) fn mono_char_width(ui: &egui::Ui, mono_font: &FontId) -> f32 {
    ui.ctx()
        .fonts_mut(|f| f.glyph_width(mono_font, '0').max(7.0))
}

/// Shared empty-state card shown when an active response filter matches zero rows.
/// Returns `true` if the user clicked "Clear filter".
pub(super) fn show_filtered_empty_state(
    ui: &mut egui::Ui,
    heading: &str,
    subtitle: Option<&str>,
    p: &Palette,
) -> bool {
    theme::empty_state(
        ui,
        Some(icons::SEARCH),
        heading,
        subtitle,
        Some("Clear filter"),
        p,
    )
}

/// Build a cumulative vertical offset table (`prefix_y[i]` = Y offset of row `i`, length `count + 1`).
pub(super) fn build_prefix_y(count: usize, mut row_height: impl FnMut(usize) -> f32) -> Vec<f32> {
    let mut prefix = Vec::with_capacity(count + 1);
    prefix.push(0.0);
    let mut y = 0.0_f32;
    for idx in 0..count {
        y += row_height(idx);
        prefix.push(y);
    }
    prefix
}

/// Shared response scroll-viewport container with standard content padding and zero vertical row
/// spacing, invoking `content(ui, viewport, scroll_origin_y)` inside `response_content_frame`.
pub(super) fn show_response_viewport(
    ui: &mut egui::Ui,
    scroll_id: egui::Id,
    horizontal_scroll: bool,
    content: impl FnOnce(&mut egui::Ui, egui::Rect, f32),
) {
    let scroll = if horizontal_scroll {
        egui::ScrollArea::both()
    } else {
        egui::ScrollArea::vertical()
    };
    scroll
        .id_salt(scroll_id)
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            let scroll_origin_y = ui.cursor().top();
            theme::response_content_frame().show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                content(ui, viewport, scroll_origin_y);
            });
        });
}

/// Row count above which pointer-drag resizes fall back to a fast heuristic height estimate
/// until the pointer is released.
pub(super) const FAST_DRAG_THRESHOLD: usize = 256;

/// Width reserved for the fold-toggle chevron in code and JSON gutters.
pub(super) const CHEVRON_SLOT: f32 = 16.0;

/// Whether height calculation should run exact text layout or a fast heuristic during dragging.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HeightMeasure {
    FastEstimate,
    Exact,
}

/// Cached cumulative row heights (`prefix_y[i]` = Y offset of row `i`, length `total_rows + 1`).
pub(crate) struct WrappedHeightCache {
    pub width_px: u32,
    pub font_bits: u32,
    pub font_revision: u64,
    pub exact: bool,
    pub prefix_y: Vec<f32>,
}

impl WrappedHeightCache {
    /// Ensure `slot` contains up-to-date cumulative heights for `total_rows` rows at
    /// `(width_px, font_bits, font_revision)`. During active pointer drags on large lists
    /// (`> FAST_DRAG_THRESHOLD`), invokes `build(HeightMeasure::FastEstimate)` and upgrades to
    /// `HeightMeasure::Exact` once the pointer is released.
    pub(super) fn ensure<'a>(
        slot: &'a mut Option<Self>,
        ui: &egui::Ui,
        total_rows: usize,
        width_px: u32,
        font_bits: u32,
        build: impl FnOnce(HeightMeasure) -> Vec<f32>,
    ) -> &'a [f32] {
        let font_revision = crate::fonts::revision(ui.ctx());
        let dragging = ui.ctx().input(|i| i.pointer.any_down());
        let fast_drag = dragging && total_rows > FAST_DRAG_THRESHOLD;
        let needs_rebuild = slot.as_ref().is_none_or(|cache| {
            cache.width_px != width_px
                || cache.font_bits != font_bits
                || cache.font_revision != font_revision
                || cache.prefix_y.len() != total_rows + 1
                || (!fast_drag && !cache.exact)
        });
        if needs_rebuild {
            let mode = if fast_drag {
                HeightMeasure::FastEstimate
            } else {
                HeightMeasure::Exact
            };
            let prefix_y = build(mode);
            *slot = Some(Self {
                width_px,
                font_bits,
                font_revision,
                exact: mode == HeightMeasure::Exact,
                prefix_y,
            });
        }
        &slot.as_ref().expect("height cache populated").prefix_y
    }
}

/// Shared virtualized list layout helper for fixed-height and variable-height response views.
pub(super) struct VirtualizedList {
    viewport: egui::Rect,
    scroll_origin_y: f32,
    row_width: f32,
}

impl VirtualizedList {
    pub fn new(viewport: egui::Rect, scroll_origin_y: f32, row_width: f32) -> Self {
        Self {
            viewport,
            scroll_origin_y,
            row_width,
        }
    }

    fn top_pad(&self, ui: &egui::Ui) -> f32 {
        (ui.cursor().top() - self.scroll_origin_y).max(0.0)
    }

    /// Virtualize `total_rows` rows of uniform `row_height`, allocating exact top/bottom spacers
    /// and invoking `show_row(ui, row_idx, visible_range)` only for rows overlapping the viewport.
    pub fn show_fixed(
        &self,
        ui: &mut egui::Ui,
        total_rows: usize,
        row_height: f32,
        mut show_row: impl FnMut(&mut egui::Ui, usize, Range<usize>),
    ) {
        if total_rows == 0 || row_height <= 0.0 {
            return;
        }
        let top_pad = self.top_pad(ui);
        let visible = visible_range_fixed(self.viewport, top_pad, total_rows, row_height);

        if visible.start > 0 {
            ui.allocate_exact_size(
                Vec2::new(self.row_width, visible.start as f32 * row_height),
                Sense::hover(),
            );
        }
        for row_idx in visible.clone() {
            show_row(ui, row_idx, visible.clone());
        }
        if visible.end < total_rows {
            ui.allocate_exact_size(
                Vec2::new(
                    self.row_width,
                    (total_rows - visible.end) as f32 * row_height,
                ),
                Sense::hover(),
            );
        }
    }

    /// Virtualize rows whose cumulative offsets live in `prefix_y` (length `total_rows + 1`),
    /// invoking `show_row(ui, row_idx, row_height, visible_range)` for visible rows.
    pub fn show_variable(
        &self,
        ui: &mut egui::Ui,
        prefix_y: &[f32],
        mut show_row: impl FnMut(&mut egui::Ui, usize, f32, Range<usize>),
    ) {
        if prefix_y.len() < 2 {
            return;
        }
        let total_h = *prefix_y.last().unwrap_or(&0.0);
        let top_pad = self.top_pad(ui);
        let visible = visible_range_variable(self.viewport, top_pad, prefix_y);

        let top_space = prefix_y[visible.start];
        if top_space > 0.0 {
            ui.allocate_exact_size(Vec2::new(self.row_width, top_space), Sense::hover());
        }
        for row_idx in visible.clone() {
            let row_h = (prefix_y[row_idx + 1] - prefix_y[row_idx]).max(0.0);
            show_row(ui, row_idx, row_h, visible.clone());
        }
        let bottom_space = (total_h - prefix_y[visible.end]).max(0.0);
        if bottom_space > 0.0 {
            ui.allocate_exact_size(Vec2::new(self.row_width, bottom_space), Sense::hover());
        }
    }
}

pub(super) fn visible_range_fixed(
    viewport: egui::Rect,
    top_pad: f32,
    total_rows: usize,
    row_height: f32,
) -> Range<usize> {
    let first =
        (((viewport.min.y - top_pad) / row_height).floor().max(0.0) as usize).min(total_rows);
    let last = ((((viewport.max.y - top_pad) / row_height).ceil().max(0.0) as usize) + 1)
        .max((first + 1).min(total_rows))
        .min(total_rows);
    first..last
}

pub(super) fn visible_range_variable(
    viewport: egui::Rect,
    top_pad: f32,
    prefix_y: &[f32],
) -> Range<usize> {
    let total_rows = prefix_y.len().saturating_sub(1);
    let view_top = (viewport.min.y - top_pad).max(0.0);
    let view_bottom = (viewport.max.y - top_pad).max(view_top);
    let first = prefix_y
        .partition_point(|&y| y <= view_top)
        .saturating_sub(1)
        .min(total_rows);
    let last = (prefix_y.partition_point(|&y| y < view_bottom) + 1)
        .max((first + 1).min(total_rows))
        .min(total_rows);
    first..last
}

/// Shared line-number + fold-chevron gutter geometry for JSON and highlighted-code views.
pub(super) struct GutterMetrics {
    pub line_num_font: FontId,
    pub line_num_w: f32,
    pub gutter_w: f32,
}

pub(super) struct GutterRow {
    pub left: f32,
    pub center_y: f32,
    pub line_number: usize,
    pub fold_collapsed: Option<bool>,
    pub hovered: bool,
}

impl GutterMetrics {
    pub fn new(total_lines: usize, mono_font: &FontId, char_w: f32) -> Self {
        let line_num_font = FontId::monospace((mono_font.size - 1.5).max(10.5));
        let digits = total_lines.to_string().len().max(2);
        let line_num_w = (digits as f32 * char_w).max(20.0);
        let gutter_w = 4.0 + line_num_w + 6.0 + CHEVRON_SLOT + 4.0;
        Self {
            line_num_font,
            line_num_w,
            gutter_w,
        }
    }

    /// Paint a right-aligned 1-based line number and optional fold chevron in the shared gutter.
    pub fn paint(&self, ui: &egui::Ui, row: GutterRow, p: &Palette) {
        let painter = ui.painter();
        let line_right = row.left + 4.0 + self.line_num_w;
        let line_color = p.gutter_line_number();
        let line_galley = ui.ctx().fonts_mut(|f| {
            f.layout_no_wrap(
                row.line_number.to_string(),
                self.line_num_font.clone(),
                line_color,
            )
        });
        painter.galley(
            egui::pos2(
                line_right - line_galley.size().x,
                row.center_y - line_galley.size().y / 2.0,
            ),
            line_galley,
            line_color,
        );

        if let Some(collapsed) = row.fold_collapsed {
            let chevron_left = line_right + 6.0;
            let chevron_rect = egui::Rect::from_center_size(
                egui::pos2(chevron_left + CHEVRON_SLOT / 2.0, row.center_y),
                Vec2::splat(16.0),
            );
            if row.hovered {
                painter.rect_filled(chevron_rect, CornerRadius::same(4), p.surface_hover());
            }
            let glyph = if collapsed {
                icons::CHEVRON_RIGHT
            } else {
                icons::CHEVRON_DOWN
            };
            let chevron_color = if collapsed {
                p.accent
            } else if row.hovered {
                p.text
            } else {
                p.weak
            };
            let chevron_font = icons::font(ui.ctx(), 11.5);
            let chevron_galley = ui
                .ctx()
                .fonts_mut(|f| f.layout_no_wrap(glyph.to_owned(), chevron_font, chevron_color));
            painter.galley(
                chevron_rect.center() - chevron_galley.size() / 2.0,
                chevron_galley,
                chevron_color,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewport(min_y: f32, max_y: f32) -> egui::Rect {
        egui::Rect::from_min_max(egui::pos2(0.0, min_y), egui::pos2(400.0, max_y))
    }

    #[test]
    fn fixed_visible_range_respects_top_pad_and_clamps_to_total_rows() {
        assert_eq!(
            visible_range_fixed(viewport(0.0, 60.0), 8.0, 100, 20.0),
            0..4
        );
        assert_eq!(
            visible_range_fixed(viewport(108.0, 168.0), 8.0, 100, 20.0),
            5..9
        );
        assert_eq!(
            visible_range_fixed(viewport(1900.0, 2200.0), 8.0, 100, 20.0),
            94..100
        );
        assert_eq!(visible_range_fixed(viewport(0.0, 60.0), 0.0, 0, 20.0), 0..0);
    }

    #[test]
    fn variable_visible_range_handles_heterogeneous_row_heights() {
        let prefix_y = [0.0, 20.0, 60.0, 80.0, 140.0, 160.0];
        assert_eq!(
            visible_range_variable(viewport(0.0, 30.0), 8.0, &prefix_y),
            0..3
        );
        assert_eq!(
            visible_range_variable(viewport(68.0, 100.0), 8.0, &prefix_y),
            2..5
        );
        assert_eq!(
            visible_range_variable(viewport(150.0, 300.0), 8.0, &prefix_y),
            4..5
        );
    }

    #[test]
    fn wrapped_height_cache_rebuilds_when_font_revision_changes() {
        let ctx = egui::Context::default();
        let mut slot: Option<WrappedHeightCache> = None;
        let mut builds = 0usize;
        let font_bits = 13.0f32.to_bits();

        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = WrappedHeightCache::ensure(&mut slot, ui, 2, 400, font_bits, |_| {
                builds += 1;
                vec![0.0, 20.0, 40.0]
            });
            // Same parameters and font revision: cache hit.
            let _ = WrappedHeightCache::ensure(&mut slot, ui, 2, 400, font_bits, |_| {
                builds += 1;
                vec![0.0, 20.0, 40.0]
            });
        });
        out.textures_delta.clear();
        assert_eq!(builds, 1);

        // Apply fonts (bumping fonts::revision) without changing size, width, or row count.
        let _ = crate::fonts::apply(&ctx, &reqdeck_core::state::FontPreferences::default(), None);
        assert!(crate::fonts::revision(&ctx) > 0);

        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ = WrappedHeightCache::ensure(&mut slot, ui, 2, 400, font_bits, |_| {
                builds += 1;
                vec![0.0, 22.0, 44.0]
            });
        });
        out.textures_delta.clear();
        assert_eq!(builds, 2);
        assert_eq!(
            slot.as_ref().unwrap().font_revision,
            crate::fonts::revision(&ctx)
        );
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn fixed_visible_range_is_in_bounds_and_covers_all_overlapping_rows(
                total_rows in 0usize..300,
                row_height in 1.0f32..60.0,
                top_pad in 0.0f32..40.0,
                min_y in -20.0f32..2000.0,
                height in 0.0f32..600.0,
            ) {
                let vp = viewport(min_y, min_y + height);
                let range = visible_range_fixed(vp, top_pad, total_rows, row_height);

                prop_assert!(range.start <= range.end);
                prop_assert!(range.end <= total_rows);

                if total_rows == 0 {
                    prop_assert_eq!(range, 0..0);
                } else {
                    let view_top = (vp.min.y - top_pad).max(0.0);
                    let view_bottom = (vp.max.y - top_pad).max(view_top);
                    for row in 0..total_rows {
                        let row_top = row as f32 * row_height;
                        let row_bottom = (row + 1) as f32 * row_height;
                        if row_bottom > view_top && row_top < view_bottom {
                            prop_assert!(
                                range.contains(&row),
                                "row {row} ({row_top}..{row_bottom}) missed for view {view_top}..{view_bottom}, range={range:?}"
                            );
                        }
                    }
                }
            }

            #[test]
            fn variable_visible_range_is_in_bounds_and_covers_all_overlapping_rows(
                row_heights in prop::collection::vec(1.0f32..80.0, 0..64),
                top_pad in 0.0f32..40.0,
                min_y in -20.0f32..2000.0,
                height in 0.0f32..600.0,
            ) {
                let mut prefix_y = Vec::with_capacity(row_heights.len() + 1);
                prefix_y.push(0.0);
                let mut acc = 0.0f32;
                for h in &row_heights {
                    acc += h;
                    prefix_y.push(acc);
                }

                let total_rows = row_heights.len();
                let vp = viewport(min_y, min_y + height);
                let range = visible_range_variable(vp, top_pad, &prefix_y);

                prop_assert!(range.start <= range.end);
                prop_assert!(range.end <= total_rows);

                if total_rows == 0 {
                    prop_assert_eq!(range, 0..0);
                } else {
                    let view_top = (vp.min.y - top_pad).max(0.0);
                    let view_bottom = (vp.max.y - top_pad).max(view_top);
                    for row in 0..total_rows {
                        let row_top = prefix_y[row];
                        let row_bottom = prefix_y[row + 1];
                        if row_bottom > view_top && row_top < view_bottom {
                            prop_assert!(
                                range.contains(&row),
                                "row {row} ({row_top}..{row_bottom}) missed for view {view_top}..{view_bottom}, range={range:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}
