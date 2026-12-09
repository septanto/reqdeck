use super::{ResponseView, WrappedHeightCache};
use crate::{
    highlight, icons,
    theme::{self, Palette},
};
use eframe::egui::{
    self, FontId, Sense, Vec2,
    text::{LayoutJob, TextWrapping},
};
use posterman_core::{highlight::json_spans, sse::SseEvent};

const HEADER_HEIGHT: f32 = 22.0;
const EVENT_GAP: f32 = 8.0;

/// Laying-out context shared by measurement and rendering.
struct EventCtx<'a> {
    p: &'a Palette,
    mono_font: &'a FontId,
    line_h: f32,
    text_width: f32,
    word_wrap: bool,
}

impl EventCtx<'_> {
    fn wrap_width(&self) -> f32 {
        if self.word_wrap {
            self.text_width
        } else {
            f32::INFINITY
        }
    }
}

/// Highlighted payload job: JSON spans when the data looks like JSON, plain text otherwise.
fn data_job(event: &SseEvent, ctx: &EventCtx<'_>) -> LayoutJob {
    let data = event.data.as_str();
    let mut job = LayoutJob {
        wrap: TextWrapping::wrap_at_width(ctx.wrap_width()),
        ..Default::default()
    };
    if data.is_empty() {
        return job;
    }
    if event.json_data().is_some() {
        let spans = json_spans(data);
        let mut cursor = 0usize;
        for span in spans {
            if span.range.start > cursor {
                job.append(
                    &data[cursor..span.range.start],
                    0.0,
                    egui::TextFormat::simple(ctx.mono_font.clone(), ctx.p.syntax.plain),
                );
            }
            let mut format = egui::TextFormat::simple(
                ctx.mono_font.clone(),
                highlight::token_color(ctx.p.dark, span.kind),
            );
            if span.kind == posterman_core::highlight::TokenKind::Comment {
                format.italics = true;
            }
            job.append(&data[span.range.clone()], 0.0, format);
            cursor = span.range.end;
        }
        if cursor < data.len() {
            job.append(
                &data[cursor..],
                0.0,
                egui::TextFormat::simple(ctx.mono_font.clone(), ctx.p.syntax.plain),
            );
        }
    } else {
        job.append(
            data,
            0.0,
            egui::TextFormat::simple(ctx.mono_font.clone(), ctx.p.syntax.plain),
        );
    }
    job
}

fn comment_job(comment: &str, ctx: &EventCtx<'_>) -> LayoutJob {
    let mut job = LayoutJob {
        wrap: TextWrapping::wrap_at_width(ctx.wrap_width()),
        ..Default::default()
    };
    let mut format = egui::TextFormat::simple(ctx.mono_font.clone(), ctx.p.syntax.comment);
    format.italics = true;
    job.append(&format!(": {comment}"), 0.0, format);
    job
}

/// `(height, min_content_width)` of one event block for the current width and font.
fn measure_event(ui: &egui::Ui, event: &SseEvent, ctx: &EventCtx<'_>) -> (f32, f32) {
    let mut height = HEADER_HEIGHT;
    let mut max_w = 220.0_f32;
    for comment in &event.comments {
        let galley = ui
            .ctx()
            .fonts_mut(|f| f.layout_job(comment_job(comment, ctx)));
        height += 2.0 + galley.size().y.max(ctx.line_h);
        max_w = max_w.max(galley.size().x + 12.0);
    }
    if !event.data.is_empty() {
        let galley = ui.ctx().fonts_mut(|f| f.layout_job(data_job(event, ctx)));
        height += 2.0 + galley.size().y.max(ctx.line_h);
        max_w = max_w.max(galley.size().x + 12.0);
    }
    (height + EVENT_GAP, max_w)
}

impl ResponseView {
    pub(super) fn show_events_body_card(&mut self, ui: &mut egui::Ui, p: &Palette, now: f64) {
        let Some(stream) = self.events.clone() else {
            self.show_raw_body_card(ui, p);
            return;
        };
        let mut copy_text: Option<String> = None;
        let mut clear_filter_clicked = false;
        let mono_font = egui::TextStyle::Monospace.resolve(ui.style());
        let line_h = ui.ctx().fonts_mut(|f| f.row_height(&mono_font)).max(16.0);
        let query = self.body_filter_query.trim().to_owned();
        let visible: Vec<usize> = if query.is_empty() {
            (0..stream.events.len()).collect()
        } else {
            stream
                .events
                .iter()
                .enumerate()
                .filter(|(_, event)| super::event_matches(event, &query))
                .map(|(index, _)| index)
                .collect()
        };
        let total = visible.len();
        let word_wrap = self.word_wrap;
        let scroll_id = self.scoped_id(if word_wrap {
            "response_events_wrapped"
        } else {
            "response_events"
        });
        let scroll_area = if word_wrap {
            egui::ScrollArea::vertical()
        } else {
            egui::ScrollArea::both()
        };

        theme::response_card_frame(p).show(ui, |ui| {
            scroll_area
                .id_salt(scroll_id)
                .auto_shrink([false, false])
                .show_viewport(ui, |ui, viewport| {
                    let scroll_origin_y = ui.cursor().top();
                    theme::response_content_frame().show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            theme::pill(
                                ui,
                                if total == 1 {
                                    "1 event".to_owned()
                                } else {
                                    format!("{total} events")
                                },
                                p.weak,
                                p.tint(p.text, if p.dark { 20 } else { 12 }),
                            );
                            if stream.truncated {
                                theme::pill(
                                    ui,
                                    "Event limit reached",
                                    p.warning,
                                    p.tint(p.warning, if p.dark { 38 } else { 24 }),
                                );
                            }
                        });
                        ui.add_space(6.0);

                        if total == 0 {
                            if theme::empty_state(
                                ui,
                                Some(icons::SEARCH),
                                "No matching events",
                                Some("Try a different event query."),
                                Some("Clear filter"),
                                p,
                            ) {
                                clear_filter_clicked = true;
                            }
                            return;
                        }

                        let panel_width = ui.available_width().max(120.0);
                        let text_width = (panel_width - 12.0).max(60.0);
                        let ctx = EventCtx {
                            p,
                            mono_font: &mono_font,
                            line_h,
                            text_width,
                            word_wrap,
                        };

                        let font_bits = mono_font.size.to_bits();
                        let width_px = panel_width.round() as u32;
                        let needs_rebuild = self.events_heights.as_ref().is_none_or(|cache| {
                            cache.width_px != width_px
                                || cache.font_bits != font_bits
                                || cache.prefix_y.len() != total + 1
                        }) || self.events_heights_query != query
                            || self.events_heights_wrap != word_wrap;
                        if needs_rebuild {
                            let mut prefix_y = Vec::with_capacity(total + 1);
                            prefix_y.push(0.0);
                            let mut y = 0.0_f32;
                            let mut max_content_w = 0.0_f32;
                            for &index in &visible {
                                let Some(event) = stream.events.get(index) else {
                                    continue;
                                };
                                let (event_h, event_w) = measure_event(ui, event, &ctx);
                                y += event_h;
                                max_content_w = max_content_w.max(event_w);
                                prefix_y.push(y);
                            }
                            self.events_heights = Some(WrappedHeightCache {
                                width_px,
                                font_bits,
                                exact: true,
                                prefix_y,
                            });
                            self.events_heights_query = query.clone();
                            self.events_heights_wrap = word_wrap;
                            self.events_content_width = max_content_w;
                        }
                        let prefix_y = self
                            .events_heights
                            .as_ref()
                            .map(|cache| cache.prefix_y.clone())
                            .unwrap_or_default();
                        if prefix_y.len() != total + 1 {
                            return;
                        }
                        let row_width = if word_wrap {
                            panel_width
                        } else {
                            panel_width.max(self.events_content_width)
                        };
                        let total_h = *prefix_y.last().unwrap_or(&0.0);
                        let top_pad = (ui.cursor().top() - scroll_origin_y).max(0.0);
                        let view_top = (viewport.min.y - top_pad).max(0.0);
                        let view_bottom = (viewport.max.y - top_pad).max(view_top);
                        let first = prefix_y
                            .partition_point(|&y| y <= view_top)
                            .saturating_sub(1)
                            .min(total);
                        let last = (prefix_y.partition_point(|&y| y < view_bottom) + 1)
                            .max((first + 1).min(total))
                            .min(total);

                        let top_space = prefix_y[first];
                        if top_space > 0.0 {
                            ui.allocate_exact_size(Vec2::new(row_width, top_space), Sense::hover());
                        }
                        for visible_index in first..last {
                            let Some(&index) = visible.get(visible_index) else {
                                continue;
                            };
                            let Some(event) = stream.events.get(index) else {
                                continue;
                            };
                            let height = (prefix_y[visible_index + 1] - prefix_y[visible_index])
                                .max(HEADER_HEIGHT);
                            let (rect, _) = ui
                                .allocate_exact_size(Vec2::new(row_width, height), Sense::hover());
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .id_salt(("response_event", index))
                                    .max_rect(rect),
                                |ui| {
                                    if let Some(text) = show_event(ui, index, event, &ctx) {
                                        copy_text = Some(text);
                                    }
                                },
                            );
                            let line_y = rect.bottom() - EVENT_GAP / 2.0;
                            ui.painter().hline(
                                rect.x_range(),
                                line_y,
                                egui::Stroke::new(1.0, p.border),
                            );
                        }
                        let bottom_space = (total_h - prefix_y[last]).max(0.0);
                        if bottom_space > 0.0 {
                            ui.allocate_exact_size(
                                Vec2::new(row_width, bottom_space),
                                Sense::hover(),
                            );
                        }
                    });
                });
        });

        if let Some(text) = copy_text {
            self.copy_to_clipboard(ui.ctx(), text, now);
        }
        if clear_filter_clicked {
            self.body_filter_query.clear();
            self.focus_filter = true;
        }
    }
}

/// Render one event block inside the rect reserved by the caller.
fn show_event(
    ui: &mut egui::Ui,
    index: usize,
    event: &SseEvent,
    ctx: &EventCtx<'_>,
) -> Option<String> {
    let p = ctx.p;
    let mut copy_text = None;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.horizontal(|ui| {
            ui.set_min_height(HEADER_HEIGHT);
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.add(
                egui::Label::new(
                    egui::RichText::new(format!("#{}", index + 1))
                        .monospace()
                        .small()
                        .color(p.weak),
                )
                .truncate(),
            );
            let name = event.display_name();
            let is_default = event.event.is_none();
            let color = if is_default { p.weak } else { p.accent };
            theme::pill(ui, name, color, p.tint(color, if p.dark { 40 } else { 26 }));
            if let Some(id) = &event.id {
                theme::pill(
                    ui,
                    format!("id {id}"),
                    p.weak,
                    p.tint(p.text, if p.dark { 20 } else { 12 }),
                );
            }
            if let Some(retry) = event.retry {
                theme::pill(
                    ui,
                    format!("retry {retry} ms"),
                    p.weak,
                    p.tint(p.text, if p.dark { 20 } else { 12 }),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !event.data.is_empty()
                    && theme::icon_button(ui, icons::COPY, "Copy event data", false, true, p)
                        .on_hover_text("Copy event data")
                        .clicked()
                {
                    copy_text = Some(event.data.clone());
                }
            });
        });

        for comment in &event.comments {
            let label = egui::Label::new(comment_job(comment, ctx)).selectable(true);
            if ctx.word_wrap {
                ui.scope(|ui| {
                    ui.set_max_width(ctx.text_width);
                    ui.add(label.wrap());
                });
            } else {
                ui.add(label.extend());
            }
        }

        if !event.data.is_empty() {
            let label = egui::Label::new(data_job(event, ctx)).selectable(true);
            if ctx.word_wrap {
                ui.scope(|ui| {
                    ui.set_max_width(ctx.text_width);
                    ui.add(label.wrap());
                });
            } else {
                ui.add(label.extend());
            }
        }
    });
    copy_text
}

#[cfg(test)]
mod tests {
    use super::*;
    use posterman_core::sse::parse_sse;

    #[test]
    fn data_job_highlights_json_payloads_and_keeps_plain_text_verbatim() {
        let p = Palette::new(true);
        let mono = FontId::monospace(13.0);
        let ctx = EventCtx {
            p: &p,
            mono_font: &mono,
            line_h: 16.0,
            text_width: 400.0,
            word_wrap: false,
        };
        let stream = parse_sse("event: ping\ndata: {\"a\": 1}\n\ndata: plain text\n\n").unwrap();
        let json_job = data_job(&stream.events[0], &ctx);
        assert_eq!(json_job.text, "{\"a\": 1}");
        assert!(json_job.sections.len() > 1);
        let plain_job = data_job(&stream.events[1], &ctx);
        assert_eq!(plain_job.text, "plain text");
        assert_eq!(plain_job.sections.len(), 1);

        // Empty payloads produce an empty job rather than a stray section.
        let empty = parse_sse(": keep-alive\n\n").unwrap();
        assert!(data_job(&empty.events[0], &ctx).text.is_empty());
        assert_eq!(comment_job("note", &ctx).text, ": note");
    }
}
