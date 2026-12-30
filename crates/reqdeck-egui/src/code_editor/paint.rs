use crate::{
    code_editor::{
        galley_cache::LineGalleyCache,
        layout::{
            EditorMetrics, GUTTER_RIGHT_PAD, LayoutQuery, LineHeightTable, byte_to_rect,
            gutter_number_font, selection_rects,
        },
    },
    theme::Palette,
};
use eframe::egui::{self, Color32, FontId, Stroke};
use reqdeck_core::{
    code_editor::{FoldMap, FoldRegion, LineIndex, Selection, find_matching_bracket},
    editor::SyntaxKind,
};
use std::{
    collections::{BTreeSet, HashMap},
    ops::Range,
};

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

/// Clickable action button painted in the code editor gutter for a specific logical line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorGutterAction {
    /// 0-based logical line index.
    pub line: usize,
    /// Opaque payload identifying the action (e.g., request block index).
    pub index: usize,
    /// Accessible label and hover tooltip text.
    pub tooltip: String,
    /// Whether this action is currently running/in-flight.
    pub active: bool,
    /// Whether this is the request under the cursor.
    pub current: bool,
    /// Whether clicking is enabled.
    pub enabled: bool,
}

/// Optional IME preedit state to paint inline at the caret.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImePreedit<'a> {
    pub text: &'a str,
}

/// Screen-space hit target for a collapsed fold's inline `… N lines` badge.
#[derive(Clone, Copy, Debug)]
pub struct FoldBadgeHit {
    pub open_line: usize,
    pub rect: egui::Rect,
    pub hidden_count: usize,
}

/// Inputs for [`paint_editor`].
pub struct PaintArgs<'a> {
    pub text: &'a str,
    pub line_index: &'a LineIndex,
    pub fold_map: &'a FoldMap,
    pub folds_by_open: &'a HashMap<usize, FoldRegion>,
    pub collapsed_folds: &'a BTreeSet<usize>,
    pub font: &'a FontId,
    pub syntax: SyntaxKind,
    pub metrics: &'a EditorMetrics,
    pub viewport_rect: egui::Rect,
    pub content_origin: egui::Pos2,
    pub visible_lines: &'a [usize],
    pub selection: Selection,
    pub show_line_numbers: bool,
    /// Tint the line that holds the caret.
    pub show_active_line: bool,
    pub focused: bool,
    pub show_caret: bool,
    pub ime_preedit: Option<ImePreedit<'a>>,
    pub line_markers: &'a [EditorLineMarker],
    /// Logical lines of the request under the cursor, marked with a bar at the left edge.
    pub active_lines: Option<Range<usize>>,
}

/// Result of a single paint pass.
pub struct PaintResult {
    pub caret_rect: egui::Rect,
    pub max_visible_line_width: f32,
    pub fold_badges: Vec<FoldBadgeHit>,
}

/// Paint the virtualized code editor viewport onto `ui.painter()` clipped to `args.viewport_rect`.
pub fn paint_editor(
    ui: &egui::Ui,
    args: &PaintArgs<'_>,
    cache: &mut LineGalleyCache,
    mut height_table: Option<&mut LineHeightTable>,
) -> PaintResult {
    let palette = Palette::of(ui.ctx());
    let dark = palette.dark;
    let painter = ui.painter_at(args.viewport_rect);

    // 1. Background fill
    painter.rect_filled(args.viewport_rect, 0.0, palette.text_edit);

    let text_x = args.content_origin.x + args.metrics.text_x_offset;
    let gutter_right = args.content_origin.x + args.metrics.gutter_width;

    let query = LayoutQuery {
        text: args.text,
        line_index: args.line_index,
        fold_map: args.fold_map,
        font: args.font,
        dark,
        syntax: args.syntax,
        metrics: args.metrics,
        origin: args.content_origin,
    };

    // 2. Active-line subtle highlight
    let caret_line = args.line_index.byte_to_line(args.selection.head);
    if args.show_active_line && args.visible_lines.contains(&caret_line) {
        let line_top =
            args.metrics
                .line_top(caret_line, height_table.as_deref_mut(), args.fold_map);
        let line_h = args
            .metrics
            .line_height(caret_line, height_table.as_deref());
        let active_rect = egui::Rect::from_min_max(
            egui::pos2(args.viewport_rect.left(), args.content_origin.y + line_top),
            egui::pos2(
                args.viewport_rect.right(),
                args.content_origin.y + line_top + line_h,
            ),
        );
        let active_bg = palette.tint(palette.weak, 16);
        painter.rect_filled(active_rect, 0.0, active_bg);
    }

    // 3. Bar along the request under the cursor
    if let Some(active) = &args.active_lines {
        for &line in args.visible_lines.iter().filter(|l| active.contains(l)) {
            let top = args.content_origin.y
                + args
                    .metrics
                    .line_top(line, height_table.as_deref_mut(), args.fold_map);
            let height = args.metrics.line_height(line, height_table.as_deref());
            painter.rect_filled(
                egui::Rect::from_min_size(
                    egui::pos2(args.viewport_rect.left(), top),
                    egui::vec2(2.0, height),
                ),
                0.0,
                palette.accent,
            );
        }
    }

    // 3.5. Virtualized diagnostic / runtime-error line markers
    let mut marked_lines: HashMap<usize, Color32> = HashMap::new();
    if !args.line_markers.is_empty() {
        for &line in args.visible_lines {
            let mut worst: Option<MarkerSeverity> = None;
            for marker in args.line_markers {
                // Markers hidden inside a collapsed fold surface on its opener line.
                if super::marker_display_line(args.fold_map, marker.line) == line {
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
            let line_top = args
                .metrics
                .line_top(line, height_table.as_deref_mut(), args.fold_map);
            let line_h = args.metrics.line_height(line, height_table.as_deref());
            let y_top = args.content_origin.y + line_top;
            let y_bot = y_top + line_h;

            let wash_rect = egui::Rect::from_min_max(
                egui::pos2(args.viewport_rect.left(), y_top),
                egui::pos2(args.viewport_rect.right(), y_bot),
            );
            painter.rect_filled(wash_rect, 0.0, palette.adaptive_tint(base_color, 26, 22));

            marked_lines.insert(line, base_color);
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
            args.visible_lines,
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
    let number_font = gutter_number_font(args.font);
    let mut max_visible_line_width = 0.0_f32;
    let mut fold_badges = Vec::new();

    for &line in args.visible_lines {
        let content = args.line_index.line_content_range(args.text, line);
        let line_top = args
            .metrics
            .line_top(line, height_table.as_deref_mut(), args.fold_map);
        let cached = cache.get_or_shape(ui, args.text, content.clone(), query.shape_style());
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
            let num_color = marked_lines.get(&line).copied().unwrap_or(gutter_color);
            painter.text(
                egui::pos2(
                    gutter_right - GUTTER_RIGHT_PAD - args.metrics.gutter_action_width,
                    first_row_center_y,
                ),
                egui::Align2::RIGHT_CENTER,
                (args.metrics.first_line_number + line).to_string(),
                number_font.clone(),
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
            let syntax_palette = super::galley_cache::editor_syntax_palette(palette.dark);
            let italic_comments = super::galley_cache::editor_italic_comments(args.syntax);
            let mut job = egui::text::LayoutJob::default();
            job.wrap.max_width = args.metrics.wrap_width.unwrap_or(f32::INFINITY);
            if caret_in_line > content.start {
                crate::highlight::append_spans(
                    &mut job,
                    args.text,
                    cache.spans(),
                    content.start..caret_in_line,
                    args.font,
                    &syntax_palette,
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
                    line_height: Some(crate::theme::code_line_height(args.font)),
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
                    &syntax_palette,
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
                cached.galley.clone(),
                Color32::TRANSPARENT,
            );
        }

        if args.collapsed_folds.contains(&line)
            && let Some(fold) = args.folds_by_open.get(&line)
        {
            let hidden = fold.hidden_line_count();
            let badge_text = if hidden == 1 {
                "… 1 line".to_owned()
            } else {
                format!("… {hidden} lines")
            };
            let badge_galley = ui.fonts_mut(|fonts| {
                fonts.layout_no_wrap(badge_text, args.font.clone(), palette.weak)
            });
            let (last_right, last_center_y) = cached
                .galley
                .rows
                .last()
                .map(|row| (row.rect().right(), row.rect().center().y))
                .unwrap_or((0.0, args.metrics.row_height * 0.5));
            let pad_x = 5.0;
            let pill_size = egui::vec2(
                badge_galley.size().x + pad_x * 2.0,
                (badge_galley.size().y + 1.0).min(args.metrics.row_height),
            );
            let pill_min = egui::pos2(
                text_x + last_right + 6.0,
                line_y + last_center_y - pill_size.y * 0.5,
            );
            let pill_rect = egui::Rect::from_min_size(pill_min, pill_size);
            painter.galley(
                egui::pos2(
                    pill_rect.left() + pad_x,
                    pill_rect.center().y - badge_galley.size().y * 0.5,
                ),
                badge_galley,
                palette.weak,
            );
            max_visible_line_width = max_visible_line_width.max(last_right + 6.0 + pill_size.x);
            fold_badges.push(FoldBadgeHit {
                open_line: line,
                rect: pill_rect,
                hidden_count: hidden,
            });
        }
    }

    // 6. Caret
    let caret_rect = byte_to_rect(ui, &query, cache, height_table, args.selection.head);

    if args.focused && args.show_caret {
        let caret_color = palette.accent;
        painter.rect_filled(caret_rect, 0.0, caret_color);
    }

    PaintResult {
        caret_rect,
        max_visible_line_width,
        fold_badges,
    }
}
