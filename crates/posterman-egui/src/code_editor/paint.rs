use crate::{
    code_editor::{
        galley_cache::LineGalleyCache,
        layout::{
            EditorMetrics, GUTTER_RIGHT_PAD, LayoutQuery, LineHeightTable, byte_to_rect,
            selection_rects,
        },
    },
    theme::Palette,
};
use eframe::egui::{self, Color32, FontId, Stroke};
use posterman_core::{
    code_editor::{LineIndex, Selection, find_matching_bracket},
    editor::SyntaxKind,
};
use std::ops::Range;

/// Read-only context passed to optional editor overlay painters (e.g. search highlights,
/// bracket matching, diagnostic squiggles).
#[allow(dead_code)]
pub struct PaintOverlayContext<'a> {
    pub text: &'a str,
    pub line_index: &'a LineIndex,
    pub metrics: &'a EditorMetrics,
    pub origin: egui::Pos2,
    pub visible_lines: Range<usize>,
    pub palette: &'a Palette,
}

/// Callback signature for custom painter overlays (search matches, brackets, diagnostics).
pub type PaintOverlayFn<'a> = &'a mut dyn FnMut(&egui::Painter, &PaintOverlayContext<'_>);

/// Severity of a diagnostic or runtime line marker in the code editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MarkerSeverity {
    Error,
    Warning,
}

/// Line-level diagnostic or runtime-error marker painted in the gutter and line background.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorLineMarker {
    /// 0-based logical line index.
    pub line: usize,
    pub severity: MarkerSeverity,
    pub message: String,
}

/// Optional IME preedit state to paint inline at the caret.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImePreedit<'a> {
    pub text: &'a str,
}

/// Inputs for [`paint_editor`].
pub struct PaintArgs<'a> {
    pub text: &'a str,
    pub line_index: &'a LineIndex,
    pub font: &'a FontId,
    pub syntax: SyntaxKind,
    pub metrics: &'a EditorMetrics,
    pub viewport_rect: egui::Rect,
    pub content_origin: egui::Pos2,
    pub visible_lines: Range<usize>,
    pub selection: Selection,
    pub show_line_numbers: bool,
    pub focused: bool,
    pub show_caret: bool,
    pub ime_preedit: Option<ImePreedit<'a>>,
    pub line_markers: &'a [EditorLineMarker],
}

/// Result of a single paint pass.
pub struct PaintResult {
    pub caret_rect: egui::Rect,
    pub max_visible_line_width: f32,
}

/// Paint the virtualized code editor viewport onto `ui.painter()` clipped to `args.viewport_rect`.
#[allow(clippy::too_many_arguments)]
pub fn paint_editor(
    ui: &egui::Ui,
    args: &PaintArgs<'_>,
    cache: &mut LineGalleyCache,
    mut height_table: Option<&mut LineHeightTable>,
    overlay: Option<PaintOverlayFn<'_>>,
) -> PaintResult {
    let palette = Palette::of(ui.ctx());
    let dark = palette.dark;
    let painter = ui.painter_at(args.viewport_rect);

    // 1. Background fill
    painter.rect_filled(args.viewport_rect, 0.0, palette.text_edit);

    let text_x = args.content_origin.x + args.metrics.text_x_offset;
    let gutter_right = args.content_origin.x + args.metrics.gutter_width;

    // 2. Gutter background & divider
    if args.show_line_numbers && args.metrics.gutter_width > 0.0 {
        let gutter_rect = egui::Rect::from_min_max(
            egui::pos2(args.viewport_rect.left(), args.viewport_rect.top()),
            egui::pos2(gutter_right, args.viewport_rect.bottom()),
        );
        painter.rect_filled(gutter_rect, 0.0, palette.panel);
        painter.line_segment(
            [
                egui::pos2(gutter_right, args.viewport_rect.top()),
                egui::pos2(gutter_right, args.viewport_rect.bottom()),
            ],
            Stroke::new(1.0, palette.border),
        );
    }

    let query = LayoutQuery {
        text: args.text,
        line_index: args.line_index,
        font: args.font,
        dark,
        syntax: args.syntax,
        metrics: args.metrics,
        origin: args.content_origin,
    };

    // 3. Active-line subtle highlight
    let caret_line = args.line_index.byte_to_line(args.selection.head);
    if args.visible_lines.contains(&caret_line) {
        let line_top = args
            .metrics
            .line_top(caret_line, height_table.as_deref_mut());
        let line_h = args
            .metrics
            .line_height(caret_line, height_table.as_deref());
        let active_rect = egui::Rect::from_min_max(
            egui::pos2(gutter_right, args.content_origin.y + line_top),
            egui::pos2(
                args.viewport_rect.right(),
                args.content_origin.y + line_top + line_h,
            ),
        );
        let active_bg = palette.adaptive_tint(palette.text, 10, 12);
        painter.rect_filled(active_rect, 0.0, active_bg);
    }

    // 3.5. Virtualized diagnostic / runtime-error line markers
    if !args.line_markers.is_empty() {
        for line in args.visible_lines.clone() {
            let mut worst: Option<MarkerSeverity> = None;
            for marker in args.line_markers {
                if marker.line == line {
                    worst = Some(match worst {
                        Some(prev) => prev.min(marker.severity),
                        None => marker.severity,
                    });
                }
            }
            let Some(severity) = worst else {
                continue;
            };
            let base_color = match severity {
                MarkerSeverity::Error => palette.danger,
                MarkerSeverity::Warning => palette.warning,
            };
            let line_top = args.metrics.line_top(line, height_table.as_deref_mut());
            let line_h = args.metrics.line_height(line, height_table.as_deref());
            let y_top = args.content_origin.y + line_top;
            let y_bot = y_top + line_h;

            let wash_rect = egui::Rect::from_min_max(
                egui::pos2(gutter_right, y_top),
                egui::pos2(args.viewport_rect.right(), y_bot),
            );
            painter.rect_filled(wash_rect, 0.0, palette.adaptive_tint(base_color, 26, 22));

            if args.show_line_numbers && args.metrics.gutter_width > 0.0 {
                let bar_rect = egui::Rect::from_min_max(
                    egui::pos2(args.viewport_rect.left(), y_top + 1.0),
                    egui::pos2(args.viewport_rect.left() + 3.0, y_bot - 1.0),
                );
                painter.rect_filled(bar_rect, 1.0, base_color);
            }
        }
    }

    // 4. Selection highlight rectangles (visible lines only)
    if !args.selection.is_empty() {
        let sel_bg = palette.adaptive_tint(palette.accent, 75, 60);
        let rects = selection_rects(
            ui,
            &query,
            cache,
            height_table.as_deref_mut(),
            args.selection,
            args.visible_lines.clone(),
        );
        for rect in rects {
            painter.rect_filled(rect, 2.0, sel_bg);
        }
    }

    // 4.5. Matching bracket highlight (JS / HTTP, collapsed caret, visible lines only)
    if args.focused
        && args.selection.is_empty()
        && matches!(args.syntax, SyntaxKind::Js | SyntaxKind::Http)
        && let Some((open_byte, close_byte)) =
            find_matching_bracket(args.text, args.selection.head, cache.spans())
    {
        let bracket_bg = palette.adaptive_tint(palette.accent, 55, 45);
        let bracket_stroke = Stroke::new(1.0, palette.adaptive_tint(palette.accent, 140, 120));
        for byte in [open_byte, close_byte] {
            let line = args.line_index.byte_to_line(byte);
            if !args.visible_lines.contains(&line) {
                continue;
            }
            let start_rect = byte_to_rect(ui, &query, cache, height_table.as_deref_mut(), byte);
            let end_rect = byte_to_rect(ui, &query, cache, height_table.as_deref_mut(), byte + 1);
            let glyph_rect = if (end_rect.top() - start_rect.top()).abs() < 1.0
                && end_rect.left() > start_rect.left()
            {
                egui::Rect::from_min_max(
                    start_rect.min,
                    egui::pos2(end_rect.left(), start_rect.bottom()),
                )
            } else {
                egui::Rect::from_min_size(
                    start_rect.min,
                    egui::vec2(args.metrics.char_width, start_rect.height()),
                )
            };
            painter.rect(
                glyph_rect,
                2.0,
                bracket_bg,
                bracket_stroke,
                egui::StrokeKind::Inside,
            );
        }
    }

    // 5. Visible lines: gutter numbers + shaped galleys
    let gutter_color = palette.gutter_line_number();
    let active_gutter_color = palette.text;
    let mut max_visible_line_width = 0.0_f32;

    for line in args.visible_lines.clone() {
        let content = args.line_index.line_content_range(args.text, line);
        let line_top = args.metrics.line_top(line, height_table.as_deref_mut());
        let cached = cache.get_or_shape(
            ui,
            args.text,
            content.clone(),
            args.font,
            dark,
            args.metrics.wrap_width,
            args.syntax,
        );
        max_visible_line_width = max_visible_line_width.max(cached.width);

        if args.metrics.wrap_width.is_some()
            && let Some(table) = height_table.as_deref_mut()
        {
            table.update_measured(line, cached.height);
        }

        let line_y = args.content_origin.y + line_top;

        if args.show_line_numbers && args.metrics.gutter_width > 0.0 {
            let first_row_center_y = cached
                .galley
                .rows
                .first()
                .map(|row| line_y + row.rect().center().y)
                .unwrap_or(line_y + args.metrics.row_height * 0.5);
            let num_color = if line == caret_line {
                active_gutter_color
            } else {
                gutter_color
            };
            painter.text(
                egui::pos2(gutter_right - GUTTER_RIGHT_PAD, first_row_center_y),
                egui::Align2::RIGHT_CENTER,
                (args.metrics.first_line_number + line).to_string(),
                args.font.clone(),
                num_color,
            );
        }

        // When IME composition is active on this line, splice the underlined preedit text
        // inline so trailing characters shift right cleanly instead of being drawn over.
        if args.focused
            && line == caret_line
            && let Some(preedit) = &args.ime_preedit
            && !preedit.text.is_empty()
        {
            let caret_in_line = args.selection.head.clamp(content.start, content.end);
            let italic_comments = matches!(args.syntax, SyntaxKind::Http | SyntaxKind::Js);
            let mut job = egui::text::LayoutJob::default();
            job.wrap.max_width = args.metrics.wrap_width.unwrap_or(f32::INFINITY);
            if caret_in_line > content.start {
                crate::highlight::append_spans(
                    &mut job,
                    args.text,
                    cache.spans(),
                    content.start..caret_in_line,
                    args.font,
                    &palette.syntax,
                    italic_comments,
                );
            }
            job.append(
                preedit.text,
                0.0,
                egui::TextFormat {
                    font_id: args.font.clone(),
                    color: palette.text,
                    background: palette.widget,
                    underline: Stroke::new(1.5, palette.accent),
                    ..Default::default()
                },
            );
            if content.end > caret_in_line {
                crate::highlight::append_spans(
                    &mut job,
                    args.text,
                    cache.spans(),
                    caret_in_line..content.end,
                    args.font,
                    &palette.syntax,
                    italic_comments,
                );
            }
            let composed_galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
            painter.galley(
                egui::pos2(text_x, line_y),
                composed_galley,
                Color32::TRANSPARENT,
            );
        } else {
            painter.galley(
                egui::pos2(text_x, line_y),
                cached.galley,
                Color32::TRANSPARENT,
            );
        }
    }

    // 6. Optional overlay hook (search matches, bracket highlights, diagnostics)
    if let Some(draw_overlay) = overlay {
        let ctx = PaintOverlayContext {
            text: args.text,
            line_index: args.line_index,
            metrics: args.metrics,
            origin: args.content_origin,
            visible_lines: args.visible_lines.clone(),
            palette: &palette,
        };
        draw_overlay(&painter, &ctx);
    }

    // 7. Caret
    let caret_rect = byte_to_rect(ui, &query, cache, height_table, args.selection.head);

    if args.focused && args.show_caret {
        let caret_color = palette.accent;
        painter.rect_filled(caret_rect, 0.0, caret_color);
    }

    PaintResult {
        caret_rect,
        max_visible_line_width,
    }
}
