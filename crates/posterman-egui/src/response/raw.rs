use super::{
    ResponseView,
    virtual_list::{HeightMeasure, VirtualizedList, WrappedHeightCache},
};
use crate::theme::{self, Palette};
use eframe::egui::{
    self, FontId, Vec2,
    text::{LayoutJob, TextWrapping},
};
use std::ops::Range;

struct RawMeasureCtx<'a> {
    text: &'a str,
    lines: &'a [Range<usize>],
    mono_font: &'a FontId,
    color: egui::Color32,
    row_width: f32,
    char_w: f32,
    line_h: f32,
}

impl ResponseView {
    pub(super) fn show_raw_body_card(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let mono_font = egui::TextStyle::Monospace.resolve(ui.style());
        let line_h = ui.ctx().fonts_mut(|f| f.row_height(&mono_font)).max(16.0);
        let char_w = ui
            .ctx()
            .fonts_mut(|f| f.glyph_width(&mono_font, '0').max(7.0));
        let empty_scroll_id = self.scoped_id("response_content_raw_empty");
        let wrapped_scroll_id = self.scoped_id("response_content_raw_wrapped");
        let raw_scroll_id = self.scoped_id("response_content_raw");

        theme::response_card_frame(p).show(ui, |ui| {
            if self.state.body_text.is_empty() {
                egui::ScrollArea::vertical()
                    .id_salt(empty_scroll_id)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        theme::response_content_frame().show(ui, |ui| {
                            if self.state.binary {
                                paint_binary_banner(ui, p);
                            }
                            ui.vertical_centered(|ui| {
                                ui.add_space(20.0);
                                ui.label(egui::RichText::new("Empty body").small().color(p.weak));
                            });
                        });
                    });
                return;
            }

            let total_lines = self.raw_lines.len();
            let body_text = self.state.body_text.as_str();
            let raw_lines = &self.raw_lines;
            let binary = self.state.binary;

            if self.word_wrap {
                if total_lines <= 128 && body_text.len() <= 64 * 1024 {
                    egui::ScrollArea::vertical()
                        .id_salt(wrapped_scroll_id)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            theme::response_content_frame().show(ui, |ui| {
                                if binary {
                                    paint_binary_banner(ui, p);
                                }
                                ui.spacing_mut().item_spacing.y = 0.0;
                                for range in raw_lines {
                                    let line = &body_text[range.clone()];
                                    ui.add(
                                        egui::Label::new(egui::RichText::new(line).monospace())
                                            .selectable(true)
                                            .wrap(),
                                    );
                                }
                            });
                        });
                } else {
                    let font_bits = mono_font.size.to_bits();
                    let raw_wrapped_heights = &mut self.raw_wrapped_heights;
                    egui::ScrollArea::vertical()
                        .id_salt(wrapped_scroll_id)
                        .auto_shrink([false, false])
                        .show_viewport(ui, |ui, viewport| {
                            let scroll_origin_y = ui.cursor().top();
                            theme::response_content_frame().show(ui, |ui| {
                                if binary {
                                    paint_binary_banner(ui, p);
                                }
                                ui.spacing_mut().item_spacing.y = 0.0;
                                let row_width = ui.available_width().max(80.0);
                                let width_px = row_width.round() as u32;
                                let measure_ctx = RawMeasureCtx {
                                    text: body_text,
                                    lines: raw_lines,
                                    mono_font: &mono_font,
                                    color: p.text,
                                    row_width,
                                    char_w,
                                    line_h,
                                };
                                let prefix_y = WrappedHeightCache::ensure(
                                    raw_wrapped_heights,
                                    ui,
                                    total_lines,
                                    width_px,
                                    font_bits,
                                    |mode| match mode {
                                        HeightMeasure::FastEstimate => {
                                            estimate_raw_wrapped_prefix_y(&measure_ctx)
                                        }
                                        HeightMeasure::Exact => {
                                            compute_raw_wrapped_prefix_y(ui, &measure_ctx)
                                        }
                                    },
                                );
                                VirtualizedList::new(viewport, scroll_origin_y, row_width)
                                    .show_variable(ui, prefix_y, |ui, row_idx, _, _| {
                                        if let Some(range) = raw_lines.get(row_idx) {
                                            let line = &body_text[range.clone()];
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(line).monospace(),
                                                )
                                                .selectable(true)
                                                .wrap(),
                                            );
                                        }
                                    });
                            });
                        });
                }
            } else {
                let content_min_w = (self.max_raw_line_chars as f32) * char_w + 16.0;
                egui::ScrollArea::both()
                    .id_salt(raw_scroll_id)
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport| {
                        let scroll_origin_y = ui.cursor().top();
                        theme::response_content_frame().show(ui, |ui| {
                            if binary {
                                paint_binary_banner(ui, p);
                            }
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let row_width = ui.available_width().max(content_min_w);
                            VirtualizedList::new(viewport, scroll_origin_y, row_width).show_fixed(
                                ui,
                                total_lines,
                                line_h,
                                |ui, row_idx, _| {
                                    if let Some(range) = raw_lines.get(row_idx) {
                                        let line = &body_text[range.clone()];
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(row_width, line_h),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(line).monospace(),
                                                    )
                                                    .selectable(true)
                                                    .extend(),
                                                );
                                            },
                                        );
                                    }
                                },
                            );
                        });
                    });
            }
        });
    }
}

fn paint_binary_banner(ui: &mut egui::Ui, p: &Palette) {
    theme::pill(
        ui,
        "Binary/non-UTF-8 body · hex preview (first 4096 bytes)",
        p.warning,
        p.tint(p.warning, if p.dark { 38 } else { 24 }),
    );
    ui.add_space(6.0);
}

pub(super) fn index_raw_lines(text: &str) -> (Vec<Range<usize>>, usize) {
    if text.is_empty() {
        return (Vec::new(), 0);
    }
    let mut lines = Vec::new();
    let mut max_chars = 0usize;
    let mut start = 0usize;
    let bytes = text.as_bytes();
    for (idx, &byte) in bytes.iter().enumerate() {
        if byte == b'\n' {
            let end = if idx > start && bytes[idx - 1] == b'\r' {
                idx - 1
            } else {
                idx
            };
            max_chars = max_chars.max(text[start..end].chars().count());
            lines.push(start..end);
            start = idx + 1;
        }
    }
    if start < bytes.len() {
        max_chars = max_chars.max(text[start..].chars().count());
        lines.push(start..bytes.len());
    } else if bytes.last() == Some(&b'\n') {
        lines.push(start..start);
    }
    (lines, max_chars)
}

fn estimate_raw_wrapped_prefix_y(ctx: &RawMeasureCtx<'_>) -> Vec<f32> {
    let mut prefix = Vec::with_capacity(ctx.lines.len() + 1);
    prefix.push(0.0);
    let mut y = 0.0_f32;
    let chars_per_line = (ctx.row_width / ctx.char_w).floor().max(1.0);
    for range in ctx.lines {
        let len = ctx.text[range.clone()].len().max(1) as f32;
        let wrapped_lines = (len / chars_per_line).ceil().max(1.0);
        y += wrapped_lines * ctx.line_h;
        prefix.push(y);
    }
    prefix
}

fn compute_raw_wrapped_prefix_y(ui: &egui::Ui, ctx: &RawMeasureCtx<'_>) -> Vec<f32> {
    let mut prefix = Vec::with_capacity(ctx.lines.len() + 1);
    prefix.push(0.0);
    let mut y = 0.0_f32;
    for range in ctx.lines {
        let line = &ctx.text[range.clone()];
        let h = if line.is_empty()
            || (line.is_ascii() && (line.len() as f32) * ctx.char_w + 8.0 <= ctx.row_width)
        {
            ctx.line_h
        } else {
            let mut job = LayoutJob::simple(
                line.to_owned(),
                ctx.mono_font.clone(),
                ctx.color,
                ctx.row_width,
            );
            job.wrap = TextWrapping::wrap_at_width(ctx.row_width);
            let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
            galley.size().y.max(ctx.line_h)
        };
        y += h;
        prefix.push(y);
    }
    prefix
}
