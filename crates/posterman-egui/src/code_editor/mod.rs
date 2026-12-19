//! Retained-mode, virtualized code editor widget built on `egui::Painter`
//! and a per-line `Arc<egui::Galley>` cache.

pub mod galley_cache;
pub mod layout;
pub mod paint;

use eframe::egui::{self, FontId};
use galley_cache::{LexRequest, LineGalleyCache};
use layout::{EditorMetrics, LayoutQuery, LineHeightTable, hovered_byte_at_pos};
use paint::{ImePreedit, PaintArgs, PaintOverlayFn, paint_editor};
use posterman_core::{
    code_editor::{LineIndex, Selection},
    editor::SyntaxKind,
    highlight::ResponseHighlightContext,
};
use std::{collections::BTreeSet, ops::Range};

/// Configuration for rendering the retained code editor viewport.
pub struct CodeEditorConfig<'a> {
    #[allow(dead_code)]
    pub id: egui::Id,
    pub syntax: SyntaxKind,
    pub buffer_rev: u64,
    pub known: Option<&'a BTreeSet<String>>,
    pub known_rev: Option<u64>,
    pub responses: Option<ResponseHighlightContext<'a>>,
    pub responses_rev: Option<u64>,
    pub first_line_number: usize,
    pub min_gutter_digits: usize,
    pub show_line_numbers: bool,
    pub word_wrap: bool,
}

/// Output from rendering a frame of the retained code editor.
#[allow(dead_code)]
pub struct CodeEditorViewOutput {
    pub response: egui::Response,
    pub hovered_byte: Option<usize>,
    pub caret_rect: egui::Rect,
    pub visible_lines: Range<usize>,
    pub max_visible_line_width: f32,
}

/// Render a read-only virtualized viewport of `text` using `egui::Painter` + per-line `Galley` cache.
///
/// Phase 3 will layer full keyboard, pointer, clipboard, and IME input handling on top of this.
#[allow(clippy::too_many_arguments, dead_code)]
pub fn show_readonly(
    ui: &mut egui::Ui,
    text: &str,
    line_index: &LineIndex,
    selection: Selection,
    cache: &mut LineGalleyCache,
    mut height_table: Option<&mut LineHeightTable>,
    max_unwrapped_width: f32,
    config: &CodeEditorConfig<'_>,
    overlay: Option<PaintOverlayFn<'_>>,
) -> CodeEditorViewOutput {
    let font: FontId = egui::TextStyle::Monospace.resolve(ui.style());
    let dark = ui.visuals().dark_mode;
    let available = ui.available_size();

    cache.begin_frame();
    cache.sync_lex(LexRequest {
        text,
        buffer_rev: config.buffer_rev,
        syntax: config.syntax,
        known: config.known,
        known_rev: config.known_rev,
        responses: config.responses,
        responses_rev: config.responses_rev,
    });

    // Compute preliminary metrics to obtain wrap_width, then sync wrapped height table if needed.
    let prelim_metrics = EditorMetrics::compute(
        ui,
        &font,
        line_index.line_count(),
        config.first_line_number,
        config.min_gutter_digits,
        config.show_line_numbers,
        config.word_wrap,
        available.x,
        max_unwrapped_width,
        None,
    );
    cache.sync_style(
        ui.ctx(),
        &font,
        dark,
        prelim_metrics.wrap_width,
        config.syntax,
    );

    if let (Some(wrap_w), Some(table)) = (prelim_metrics.wrap_width, height_table.as_deref_mut()) {
        table.sync(
            text,
            line_index,
            config.buffer_rev,
            wrap_w,
            prelim_metrics.row_height,
            prelim_metrics.char_width,
        );
    }

    let metrics = EditorMetrics::compute(
        ui,
        &font,
        line_index.line_count(),
        config.first_line_number,
        config.min_gutter_digits,
        config.show_line_numbers,
        config.word_wrap,
        available.x,
        max_unwrapped_width,
        height_table.as_deref_mut(),
    );

    let desired_size = egui::vec2(
        metrics.content_width.max(available.x),
        metrics.total_height.max(available.y),
    );
    let (rect, response) = ui.allocate_exact_size(desired_size, egui::Sense::click_and_drag());
    let viewport_rect = rect.intersect(ui.clip_rect());

    let local_y_min = (viewport_rect.top() - rect.top()).max(0.0);
    let local_y_max = (viewport_rect.bottom() - rect.top()).max(0.0);
    let visible_lines =
        metrics.visible_lines(local_y_min, local_y_max, height_table.as_deref_mut());

    let paint_result = paint_editor(
        ui,
        &PaintArgs {
            text,
            line_index,
            font: &font,
            syntax: config.syntax,
            metrics: &metrics,
            viewport_rect,
            content_origin: rect.min,
            visible_lines: visible_lines.clone(),
            selection: selection.clamp(text),
            show_line_numbers: config.show_line_numbers,
            focused: response.has_focus(),
            show_caret: response.has_focus(),
            ime_preedit: None::<ImePreedit<'_>>,
        },
        cache,
        height_table.as_deref_mut(),
        overlay,
    );

    let hovered_byte = response.hover_pos().and_then(|pos| {
        let query = LayoutQuery {
            text,
            line_index,
            font: &font,
            dark,
            syntax: config.syntax,
            metrics: &metrics,
            origin: rect.min,
        };
        hovered_byte_at_pos(ui, &query, cache, height_table, pos)
    });

    CodeEditorViewOutput {
        response,
        hovered_byte,
        caret_rect: paint_result.caret_rect,
        visible_lines,
        max_visible_line_width: paint_result.max_visible_line_width,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_editor::layout::{byte_to_rect, pos_to_byte, selection_rects};

    fn make_input(width: f32, height: f32) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, height),
            )),
            ..Default::default()
        }
    }

    #[test]
    fn ten_thousand_line_virtualization_shapes_only_visible_lines() {
        let mut text = String::with_capacity(200_000);
        for i in 0..10_000 {
            text.push_str(&format!("GET https://example.com/items/{i}\n"));
        }
        let line_index = LineIndex::from_text(&text);
        let mut cache = LineGalleyCache::default();
        let ctx = egui::Context::default();

        let config = CodeEditorConfig {
            id: egui::Id::unique("virt_10k"),
            syntax: SyntaxKind::Http,
            buffer_rev: 1,
            known: None,
            known_rev: Some(1),
            responses: None,
            responses_rev: Some(1),
            first_line_number: 1,
            min_gutter_digits: 4,
            show_line_numbers: true,
            word_wrap: false,
        };

        // Frame 1: top of 10,000-line file in a 400x300 viewport.
        let mut visible_frame1 = 0..0;
        ctx.run_ui(make_input(400.0, 300.0), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let out = show_readonly(
                            ui,
                            &text,
                            &line_index,
                            Selection::collapsed(0),
                            &mut cache,
                            None,
                            0.0,
                            &config,
                            None,
                        );
                        visible_frame1 = out.visible_lines;
                    });
            });
        })
        .textures_delta
        .clear();

        assert_eq!(cache.lex_count, 1);
        assert!(
            cache.shape_count > 0 && cache.shape_count < 60,
            "expected only visible lines shaped, got shape_count={} (visible={visible_frame1:?})",
            cache.shape_count
        );
        let shapes_after_frame1 = cache.shape_count;

        // Frame 2: identical state -> zero re-lex and zero re-shape.
        ctx.run_ui(make_input(400.0, 300.0), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        show_readonly(
                            ui,
                            &text,
                            &line_index,
                            Selection::collapsed(0),
                            &mut cache,
                            None,
                            0.0,
                            &config,
                            None,
                        );
                    });
            });
        })
        .textures_delta
        .clear();

        assert_eq!(cache.lex_count, 1);
        assert_eq!(cache.shape_count, shapes_after_frame1);

        // Frame 3: scrolled deep into the file -> still 1 lex, bounded cache, only newly visible shaped.
        let mut visible_scrolled = 0..0;
        ctx.run_ui(make_input(400.0, 300.0), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .vertical_scroll_offset(80_000.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let out = show_readonly(
                            ui,
                            &text,
                            &line_index,
                            Selection::collapsed(0),
                            &mut cache,
                            None,
                            0.0,
                            &config,
                            None,
                        );
                        visible_scrolled = out.visible_lines;
                    });
            });
        })
        .textures_delta
        .clear();

        assert_eq!(cache.lex_count, 1);
        assert!(
            visible_scrolled.start > 1_000,
            "expected scrolled visible lines > 1000, got {visible_scrolled:?}"
        );
        assert!(
            cache.shape_count < shapes_after_frame1 + 60,
            "expected only newly visible lines shaped after scroll, got {}",
            cache.shape_count
        );
        assert!(cache.cached_line_count() <= 1024);
    }

    #[test]
    fn word_wrap_resize_reshapes_without_relexing() {
        let text = format!(
            "### Title\nGET https://example.com/{}\nX-End: 1\n",
            "a".repeat(260)
        );
        let line_index = LineIndex::from_text(&text);
        let mut cache = LineGalleyCache::default();
        let mut height_table = LineHeightTable::default();
        let ctx = egui::Context::default();

        let config = CodeEditorConfig {
            id: egui::Id::unique("wrap_resize"),
            syntax: SyntaxKind::Http,
            buffer_rev: 1,
            known: None,
            known_rev: Some(1),
            responses: None,
            responses_rev: Some(1),
            first_line_number: 1,
            min_gutter_digits: 1,
            show_line_numbers: true,
            word_wrap: true,
        };

        ctx.run_ui(make_input(400.0, 300.0), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                show_readonly(
                    ui,
                    &text,
                    &line_index,
                    Selection::collapsed(0),
                    &mut cache,
                    Some(&mut height_table),
                    0.0,
                    &config,
                    None,
                );
            });
        })
        .textures_delta
        .clear();

        assert_eq!(cache.lex_count, 1);
        let h_at_400 = height_table.line_height(1);
        let h_line0 = height_table.line_height(0);
        assert!(
            h_at_400 > h_line0 * 1.5,
            "long line should wrap to multiple rows at width 400: line1={h_at_400}, line0={h_line0}"
        );

        // Resize narrower: re-shapes lines, does NOT re-lex.
        ctx.run_ui(make_input(220.0, 300.0), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                show_readonly(
                    ui,
                    &text,
                    &line_index,
                    Selection::collapsed(0),
                    &mut cache,
                    Some(&mut height_table),
                    0.0,
                    &config,
                    None,
                );
            });
        })
        .textures_delta
        .clear();

        assert_eq!(cache.lex_count, 1);
        let h_at_220 = height_table.line_height(1);
        assert!(
            h_at_220 > h_at_400,
            "narrower viewport should produce taller wrapped line: {h_at_220} vs {h_at_400}"
        );
    }

    #[test]
    fn utf8_hit_testing_and_multiline_selection_rects() {
        let text = "café\n\n世界🚀end";
        let line_index = LineIndex::from_text(text);
        let mut cache = LineGalleyCache::default();
        let ctx = egui::Context::default();

        let rocket_byte = "café\n\n世界".len();
        let mut round_trip_byte = 0;
        let mut gutter_hover = Some(999);
        let mut single_rects = Vec::new();
        let mut multi_rects = Vec::new();

        ctx.run_ui(make_input(400.0, 300.0), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let font = egui::TextStyle::Monospace.resolve(ui.style());
                let dark = ui.visuals().dark_mode;
                cache.begin_frame();
                cache.sync_lex(LexRequest {
                    text,
                    buffer_rev: 1,
                    syntax: SyntaxKind::Plain,
                    known: None,
                    known_rev: None,
                    responses: None,
                    responses_rev: None,
                });
                cache.sync_style(ui.ctx(), &font, dark, None, SyntaxKind::Plain);

                let metrics = EditorMetrics::compute(
                    ui,
                    &font,
                    line_index.line_count(),
                    1,
                    2,
                    true,
                    false,
                    400.0,
                    0.0,
                    None,
                );
                let origin = egui::pos2(0.0, 0.0);
                let query = LayoutQuery {
                    text,
                    line_index: &line_index,
                    font: &font,
                    dark,
                    syntax: SyntaxKind::Plain,
                    metrics: &metrics,
                    origin,
                };

                let caret = byte_to_rect(ui, &query, &mut cache, None, rocket_byte);
                round_trip_byte = pos_to_byte(
                    ui,
                    &query,
                    &mut cache,
                    None,
                    egui::pos2(caret.left() + 0.5, caret.center().y),
                );
                gutter_hover = hovered_byte_at_pos(
                    ui,
                    &query,
                    &mut cache,
                    None,
                    egui::pos2(4.0, caret.center().y),
                );

                single_rects = selection_rects(
                    ui,
                    &query,
                    &mut cache,
                    None,
                    Selection::new(0, "café".len()),
                    0..3,
                );
                multi_rects = selection_rects(
                    ui,
                    &query,
                    &mut cache,
                    None,
                    Selection::new(2, rocket_byte + 4),
                    0..3,
                );
            });
        })
        .textures_delta
        .clear();

        assert_eq!(round_trip_byte, rocket_byte);
        assert_eq!(gutter_hover, None);
        assert_eq!(single_rects.len(), 1);
        assert_eq!(
            multi_rects.len(),
            3,
            "expected 3 selection rects (line 0, empty line 1, line 2)"
        );
    }
}
