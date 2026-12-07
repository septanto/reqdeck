use super::{ResponseView, WrappedHeightCache};
use crate::theme::{self, Palette};
use eframe::egui::{
    self, FontId, Sense, Vec2,
    text::{LayoutJob, TextWrapping},
};
use std::ops::Range;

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
            if self.word_wrap {
                if total_lines <= 128 && self.state.body_text.len() <= 64 * 1024 {
                    egui::ScrollArea::vertical()
                        .id_salt(wrapped_scroll_id)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            theme::response_content_frame().show(ui, |ui| {
                                if self.state.binary {
                                    paint_binary_banner(ui, p);
                                }
                                ui.spacing_mut().item_spacing.y = 0.0;
                                for range in &self.raw_lines {
                                    let line = &self.state.body_text[range.clone()];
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
                    egui::ScrollArea::vertical()
                        .id_salt(wrapped_scroll_id)
                        .auto_shrink([false, false])
                        .show_viewport(ui, |ui, viewport| {
                            theme::response_content_frame().show(ui, |ui| {
                                let header_offset = if self.state.binary {
                                    paint_binary_banner(ui, p);
                                    28.0
                                } else {
                                    0.0
                                };
                                ui.spacing_mut().item_spacing.y = 0.0;
                                let row_width = ui.available_width().max(80.0);
                                let width_px = row_width.round() as u32;
                                let dragging = ui.ctx().input(|i| i.pointer.any_down());
                                let fast_drag = dragging && total_lines > 256;
                                let needs_rebuild =
                                    self.raw_wrapped_heights.as_ref().is_none_or(|cache| {
                                        cache.width_px != width_px
                                            || cache.font_bits != font_bits
                                            || cache.prefix_y.len() != total_lines + 1
                                            || (!fast_drag && !cache.exact)
                                    });
                                if needs_rebuild {
                                    let (prefix_y, exact) = if fast_drag {
                                        (
                                            estimate_raw_wrapped_prefix_y(
                                                &self.state.body_text,
                                                &self.raw_lines,
                                                row_width,
                                                char_w,
                                                line_h,
                                            ),
                                            false,
                                        )
                                    } else {
                                        (
                                            compute_raw_wrapped_prefix_y(
                                                ui,
                                                &self.state.body_text,
                                                &self.raw_lines,
                                                &mono_font,
                                                p.text,
                                                row_width,
                                                char_w,
                                                line_h,
                                            ),
                                            true,
                                        )
                                    };
                                    self.raw_wrapped_heights = Some(WrappedHeightCache {
                                        width_px,
                                        font_bits,
                                        exact,
                                        prefix_y,
                                    });
                                }
                                let prefix_y = &self.raw_wrapped_heights.as_ref().unwrap().prefix_y;
                                let total_h = *prefix_y.last().unwrap_or(&0.0);
                                let top_pad = 8.0 + header_offset;
                                let view_top = (viewport.min.y - top_pad).max(0.0);
                                let view_bottom = (viewport.max.y - top_pad).max(view_top);
                                let first_row = prefix_y
                                    .partition_point(|&y| y <= view_top)
                                    .saturating_sub(1)
                                    .min(total_lines);
                                let last_row = (prefix_y.partition_point(|&y| y < view_bottom) + 1)
                                    .max((first_row + 1).min(total_lines))
                                    .min(total_lines);

                                let top_space = prefix_y[first_row];
                                if top_space > 0.0 {
                                    ui.allocate_exact_size(
                                        Vec2::new(row_width, top_space),
                                        Sense::hover(),
                                    );
                                }
                                for range in &self.raw_lines[first_row..last_row] {
                                    let line = &self.state.body_text[range.clone()];
                                    ui.add(
                                        egui::Label::new(egui::RichText::new(line).monospace())
                                            .selectable(true)
                                            .wrap(),
                                    );
                                }
                                let bottom_space = (total_h - prefix_y[last_row]).max(0.0);
                                if bottom_space > 0.0 {
                                    ui.allocate_exact_size(
                                        Vec2::new(row_width, bottom_space),
                                        Sense::hover(),
                                    );
                                }
                            });
                        });
                }
            } else {
                let content_min_w = (self.max_raw_line_chars as f32) * char_w + 16.0;
                egui::ScrollArea::both()
                    .id_salt(raw_scroll_id)
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport| {
                        theme::response_content_frame().show(ui, |ui| {
                            let header_offset = if self.state.binary {
                                paint_binary_banner(ui, p);
                                28.0
                            } else {
                                0.0
                            };
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let row_width = ui.available_width().max(content_min_w);
                            let top_pad = 8.0 + header_offset;
                            let first_row = (((viewport.min.y - top_pad) / line_h).floor().max(0.0)
                                as usize)
                                .min(total_lines);
                            let last_row = ((((viewport.max.y - top_pad) / line_h).ceil().max(0.0)
                                as usize)
                                + 1)
                            .max((first_row + 1).min(total_lines))
                            .min(total_lines);

                            if first_row > 0 {
                                ui.allocate_exact_size(
                                    Vec2::new(row_width, first_row as f32 * line_h),
                                    Sense::hover(),
                                );
                            }
                            for range in &self.raw_lines[first_row..last_row] {
                                let line = &self.state.body_text[range.clone()];
                                ui.allocate_ui_with_layout(
                                    Vec2::new(row_width, line_h),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.add(
                                            egui::Label::new(egui::RichText::new(line).monospace())
                                                .selectable(true)
                                                .extend(),
                                        );
                                    },
                                );
                            }
                            if last_row < total_lines {
                                ui.allocate_exact_size(
                                    Vec2::new(row_width, (total_lines - last_row) as f32 * line_h),
                                    Sense::hover(),
                                );
                            }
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

fn estimate_raw_wrapped_prefix_y(
    text: &str,
    lines: &[Range<usize>],
    row_width: f32,
    char_w: f32,
    line_h: f32,
) -> Vec<f32> {
    let mut prefix = Vec::with_capacity(lines.len() + 1);
    prefix.push(0.0);
    let mut y = 0.0_f32;
    let chars_per_line = (row_width / char_w).floor().max(1.0);
    for range in lines {
        let len = text[range.clone()].len().max(1) as f32;
        let wrapped_lines = (len / chars_per_line).ceil().max(1.0);
        y += wrapped_lines * line_h;
        prefix.push(y);
    }
    prefix
}

#[allow(clippy::too_many_arguments)]
fn compute_raw_wrapped_prefix_y(
    ui: &egui::Ui,
    text: &str,
    lines: &[Range<usize>],
    mono_font: &FontId,
    color: egui::Color32,
    row_width: f32,
    char_w: f32,
    line_h: f32,
) -> Vec<f32> {
    let mut prefix = Vec::with_capacity(lines.len() + 1);
    prefix.push(0.0);
    let mut y = 0.0_f32;
    for range in lines {
        let line = &text[range.clone()];
        let h = if line.is_empty()
            || (line.is_ascii() && (line.len() as f32) * char_w + 8.0 <= row_width)
        {
            line_h
        } else {
            let mut job = LayoutJob::simple(line.to_owned(), mono_font.clone(), color, row_width);
            job.wrap = TextWrapping::wrap_at_width(row_width);
            let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
            galley.size().y.max(line_h)
        };
        y += h;
        prefix.push(y);
    }
    prefix
}
