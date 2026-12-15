use super::{
    ResponseView,
    virtual_list::{HeightMeasure, VirtualizedList, WrappedHeightCache},
};
use crate::{
    highlight, icons,
    theme::{self, Palette},
};
use eframe::egui::{
    self, FontId, Sense, Vec2,
    text::{LayoutJob, TextWrapping},
};
use posterman_core::{
    highlight::{Span, json_spans},
    sse::SseEvent,
};
use std::collections::HashMap;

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

/// Lazily compute and cache JSON syntax spans for event `index` (`None` for plain text).
fn cached_data_spans<'a>(
    cache: &'a mut HashMap<usize, Option<Vec<Span>>>,
    index: usize,
    event: &SseEvent,
) -> Option<&'a [Span]> {
    cache
        .entry(index)
        .or_insert_with(|| event.json_data().map(|_| json_spans(&event.data)))
        .as_deref()
}

/// Highlighted payload job: JSON spans when the data looks like JSON, plain text otherwise.
fn data_job(event: &SseEvent, spans: Option<&[Span]>, ctx: &EventCtx<'_>) -> LayoutJob {
    let data = event.data.as_str();
    let mut job = LayoutJob {
        wrap: TextWrapping::wrap_at_width(ctx.wrap_width()),
        ..Default::default()
    };
    if data.is_empty() {
        return job;
    }
    if let Some(spans) = spans {
        highlight::append_spans(
            &mut job,
            data,
            spans,
            0..data.len(),
            ctx.mono_font,
            &ctx.p.syntax,
            true,
        );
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
fn measure_event(
    ui: &egui::Ui,
    event: &SseEvent,
    spans: Option<&[Span]>,
    ctx: &EventCtx<'_>,
) -> (f32, f32) {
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
        let galley = ui
            .ctx()
            .fonts_mut(|f| f.layout_job(data_job(event, spans, ctx)));
        height += 2.0 + galley.size().y.max(ctx.line_h);
        max_w = max_w.max(galley.size().x + 12.0);
    }
    (height + EVENT_GAP, max_w)
}

fn estimate_event(event: &SseEvent, ctx: &EventCtx<'_>, char_w: f32) -> (f32, f32) {
    let chars_per_line = if ctx.word_wrap {
        (ctx.text_width / char_w).floor().max(1.0)
    } else {
        f32::INFINITY
    };
    let estimate_block = |text: &str, extra_prefix: usize| -> (f32, f32) {
        let mut lines = 0.0_f32;
        let mut widest = 0usize;
        for segment in text.split('\n') {
            let len = segment.len() + extra_prefix;
            widest = widest.max(len);
            let wrapped = if chars_per_line.is_finite() {
                (len.max(1) as f32 / chars_per_line).ceil().max(1.0)
            } else {
                1.0
            };
            lines += wrapped;
        }
        (lines.max(1.0) * ctx.line_h, widest as f32 * char_w + 12.0)
    };

    let mut height = HEADER_HEIGHT;
    let mut max_w = 220.0_f32;
    for comment in &event.comments {
        let (h, w) = estimate_block(comment, 2);
        height += 2.0 + h;
        max_w = max_w.max(w);
    }
    if !event.data.is_empty() {
        let (h, w) = estimate_block(&event.data, 0);
        height += 2.0 + h;
        max_w = max_w.max(w);
    }
    (height + EVENT_GAP, max_w)
}

impl ResponseView {
    pub(super) fn ensure_events_rows(&mut self) {
        let super::BodyViewState::Sse(sse) = &mut self.body_view else {
            return;
        };
        if !sse.rows_dirty {
            return;
        }
        sse.rows_dirty = false;
        let query = self.body_filter_query.trim();
        sse.visible = if query.is_empty() {
            (0..sse.events.events.len()).collect()
        } else {
            sse.events
                .events
                .iter()
                .enumerate()
                .filter(|(_, event)| event.matches_query(query))
                .map(|(index, _)| index)
                .collect()
        };
        sse.heights = None;
    }

    pub(super) fn show_events_body_card(&mut self, ui: &mut egui::Ui, p: &Palette, now: f64) {
        self.ensure_events_rows();
        let word_wrap = self.word_wrap;
        let scroll_id = self.scoped_id(if word_wrap {
            "response_events_wrapped"
        } else {
            "response_events"
        });
        let super::BodyViewState::Sse(sse) = &mut self.body_view else {
            self.show_raw_body_card(ui, p);
            return;
        };
        let stream = std::sync::Arc::clone(&sse.events);
        let mut copy_text: Option<String> = None;
        let mut clear_filter_clicked = false;
        let mono_font = egui::TextStyle::Monospace.resolve(ui.style());
        let line_h = ui.ctx().fonts_mut(|f| f.row_height(&mono_font)).max(16.0);
        let char_w = ui
            .ctx()
            .fonts_mut(|f| f.glyph_width(&mono_font, '0').max(7.0));
        let scroll_area = if word_wrap {
            egui::ScrollArea::vertical()
        } else {
            egui::ScrollArea::both()
        };

        let visible = &sse.visible;
        let total = visible.len();
        let events_heights = &mut sse.heights;
        let events_content_width = &mut sse.content_width;
        let events_data_spans = &mut sse.data_spans;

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
                                p.subtle_pill_bg(),
                            );
                            if stream.truncated {
                                theme::pill(
                                    ui,
                                    "Event limit reached",
                                    p.warning,
                                    p.pill_bg(p.warning),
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
                        let width_px = if word_wrap {
                            panel_width.round() as u32
                        } else {
                            0
                        };
                        let prefix_y = WrappedHeightCache::ensure(
                            events_heights,
                            ui,
                            total,
                            width_px,
                            font_bits,
                            |mode| {
                                let mut prefix_y = Vec::with_capacity(total + 1);
                                prefix_y.push(0.0);
                                let mut y = 0.0_f32;
                                let mut max_content_w = 0.0_f32;
                                for &index in visible {
                                    let Some(event) = stream.events.get(index) else {
                                        continue;
                                    };
                                    let (event_h, event_w) = match mode {
                                        HeightMeasure::FastEstimate => {
                                            estimate_event(event, &ctx, char_w)
                                        }
                                        HeightMeasure::Exact => {
                                            let spans = cached_data_spans(
                                                events_data_spans,
                                                index,
                                                event,
                                            );
                                            measure_event(ui, event, spans, &ctx)
                                        }
                                    };
                                    y += event_h;
                                    max_content_w = max_content_w.max(event_w);
                                    prefix_y.push(y);
                                }
                                *events_content_width = max_content_w;
                                prefix_y
                            },
                        );
                        if prefix_y.len() != total + 1 {
                            return;
                        }
                        let row_width = if word_wrap {
                            panel_width
                        } else {
                            panel_width.max(*events_content_width)
                        };
                        VirtualizedList::new(viewport, scroll_origin_y, row_width).show_variable(
                            ui,
                            prefix_y,
                            |ui, visible_index, row_h, _| {
                                let Some(&index) = visible.get(visible_index) else {
                                    return;
                                };
                                let Some(event) = stream.events.get(index) else {
                                    return;
                                };
                                let height = row_h.max(HEADER_HEIGHT);
                                let (rect, _) = ui.allocate_exact_size(
                                    Vec2::new(row_width, height),
                                    Sense::hover(),
                                );
                                ui.scope_builder(
                                    egui::UiBuilder::new()
                                        .id_salt(("response_event", index))
                                        .max_rect(rect),
                                    |ui| {
                                        let spans =
                                            cached_data_spans(events_data_spans, index, event);
                                        if let Some(text) =
                                            show_event(ui, index, event, spans, &ctx)
                                        {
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
                            },
                        );
                    });
                });
        });

        if let Some(text) = copy_text {
            self.copy_to_clipboard(ui.ctx(), text, now);
        }
        if clear_filter_clicked {
            self.body_filter_query.clear();
            self.focus_filter = true;
            self.mark_body_filter_dirty();
        }
    }
}

/// Render one event block inside the rect reserved by the caller.
fn show_event(
    ui: &mut egui::Ui,
    index: usize,
    event: &SseEvent,
    spans: Option<&[Span]>,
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
            theme::pill(ui, name, color, p.pill_bg(color));
            if let Some(id) = &event.id {
                theme::pill(ui, format!("id {id}"), p.weak, p.subtle_pill_bg());
            }
            if let Some(retry) = event.retry {
                theme::pill(ui, format!("retry {retry} ms"), p.weak, p.subtle_pill_bg());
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
            let label = egui::Label::new(data_job(event, spans, ctx)).selectable(true);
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
        let mut cache = HashMap::new();
        let json_spans_0 = cached_data_spans(&mut cache, 0, &stream.events[0]);
        assert!(json_spans_0.is_some());
        let json_job = data_job(&stream.events[0], json_spans_0, &ctx);
        assert_eq!(json_job.text, "{\"a\": 1}");
        assert!(json_job.sections.len() > 1);
        let plain_spans_1 = cached_data_spans(&mut cache, 1, &stream.events[1]);
        assert!(plain_spans_1.is_none());
        let plain_job = data_job(&stream.events[1], plain_spans_1, &ctx);
        assert_eq!(plain_job.text, "plain text");
        assert_eq!(plain_job.sections.len(), 1);
        assert_eq!(cache.len(), 2);

        // Empty payloads produce an empty job rather than a stray section.
        let empty = parse_sse(": keep-alive\n\n").unwrap();
        assert!(data_job(&empty.events[0], None, &ctx).text.is_empty());
        assert_eq!(comment_job("note", &ctx).text, ": note");
    }
}
