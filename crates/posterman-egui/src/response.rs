use crate::{
    highlight, icons,
    theme::{self, Palette},
};
use eframe::egui::{
    self, CornerRadius, CursorIcon, FontId, Margin, Sense, Stroke, TextFormat, Vec2,
    text::{LayoutJob, TextWrapping},
};
use posterman_core::{
    http::HttpResponse,
    json_tree::{
        JsonNodeKind, JsonRow, JsonRowKind, JsonTree, contains_ascii_case_insensitive, format_bytes,
    },
    response::{ResponseState, ResponseTab},
};
use std::{
    collections::HashSet,
    ops::{Deref, DerefMut, Range},
    sync::Arc,
    time::Duration,
};

const JSON_ROW_HEIGHT: f32 = 20.0;
const JSON_INDENT: f32 = 16.0;
const CHEVRON_SLOT: f32 = 16.0;
const COPY_FEEDBACK_SECS: f64 = 1.5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SplitDirection {
    #[default]
    Horizontal,
    Vertical,
}

struct WrappedHeightCache {
    width_px: u32,
    font_bits: u32,
    exact: bool,
    prefix_y: Vec<f32>,
}

#[derive(Default)]
pub struct ResponseView {
    state: ResponseState,
    json_tree: Option<Arc<JsonTree>>,
    collapsed: HashSet<usize>,
    visible_rows: Vec<JsonRow>,
    max_row_chars: usize,
    rows_dirty: bool,
    wrapped_heights: Option<WrappedHeightCache>,
    raw_lines: Vec<Range<usize>>,
    max_raw_line_chars: usize,
    raw_wrapped_heights: Option<WrappedHeightCache>,
    pub word_wrap: bool,
    pub body_filter_open: bool,
    pub body_filter_query: String,
    pub headers_filter_open: bool,
    pub headers_filter_query: String,
    focus_filter: bool,
    copied_until: Option<f64>,
}

impl Deref for ResponseView {
    type Target = ResponseState;

    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

impl DerefMut for ResponseView {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.state
    }
}

enum JsonRowAction {
    Toggle(usize),
    CollapseChildren(usize),
    ExpandSubtree(usize),
    CollapseAll,
    ExpandAll,
    CopyText(String),
}

impl ResponseView {
    pub fn begin(&mut self, origin: String) {
        self.state.begin(origin);
        self.json_tree = None;
        self.collapsed.clear();
        self.visible_rows.clear();
        self.max_row_chars = 0;
        self.rows_dirty = false;
        self.wrapped_heights = None;
        self.raw_lines.clear();
        self.max_raw_line_chars = 0;
        self.raw_wrapped_heights = None;
        self.body_filter_open = false;
        self.body_filter_query.clear();
        self.headers_filter_open = false;
        self.headers_filter_query.clear();
        self.focus_filter = false;
        self.copied_until = None;
    }

    pub fn set_pre_send_error(&mut self, origin: String, error: String) {
        self.state.set_pre_send_error(origin, error);
    }

    pub fn finish(&mut self, result: anyhow::Result<HttpResponse>) {
        self.state.finish(result);
        self.collapsed.clear();
        self.visible_rows.clear();
        self.max_row_chars = 0;
        self.wrapped_heights = None;
        self.raw_wrapped_heights = None;
        self.copied_until = None;
        let (raw_lines, max_raw_line_chars) = index_raw_lines(&self.state.body_text);
        self.raw_lines = raw_lines;
        self.max_raw_line_chars = max_raw_line_chars;
        self.json_tree = self.state.response.as_ref().and_then(|resp| {
            resp.json_tree.clone().or_else(|| {
                resp.pretty_json
                    .as_deref()
                    .and_then(JsonTree::parse)
                    .map(Arc::new)
            })
        });
        self.rows_dirty = self.json_tree.is_some();
    }

    fn toggle_filter(&mut self) {
        match self.state.tab {
            ResponseTab::Body => {
                if self.body_filter_open {
                    self.body_filter_open = false;
                    if !self.body_filter_query.is_empty() {
                        self.body_filter_query.clear();
                        self.rows_dirty = true;
                    }
                    self.focus_filter = false;
                } else {
                    self.body_filter_open = true;
                    self.focus_filter = true;
                }
            }
            ResponseTab::Headers => {
                if self.headers_filter_open {
                    self.headers_filter_open = false;
                    self.headers_filter_query.clear();
                    self.focus_filter = false;
                } else {
                    self.headers_filter_open = true;
                    self.focus_filter = true;
                }
            }
        }
    }

    fn copy_to_clipboard(&mut self, ctx: &egui::Context, text: String, now: f64) {
        ctx.copy_text(text);
        self.copied_until = Some(now + COPY_FEEDBACK_SECS);
    }

    fn ensure_visible_rows(&mut self) {
        if !self.rows_dirty {
            return;
        }
        if let Some(tree) = &self.json_tree {
            self.visible_rows = tree.visible_rows(&self.collapsed, &self.body_filter_query);
            self.max_row_chars = self
                .visible_rows
                .iter()
                .map(|row| {
                    let text_chars = tree
                        .row_fast_ascii_len(row)
                        .unwrap_or_else(|| tree.row_display_text(row).chars().count());
                    row.depth * 2 + text_chars + 4
                })
                .max()
                .unwrap_or(0);
        } else {
            self.visible_rows.clear();
            self.max_row_chars = 0;
        }
        self.wrapped_heights = None;
        self.rows_dirty = false;
    }

    pub fn show(&mut self, ui: &mut egui::Ui, split: &mut SplitDirection) {
        let p = Palette::of(ui.ctx());
        let now = ui.input(|i| i.time);
        let copied_recently = match self.copied_until {
            Some(until) if now < until => {
                ui.ctx()
                    .request_repaint_after(Duration::from_secs_f64((until - now).max(0.05)));
                true
            }
            Some(_) => {
                self.copied_until = None;
                false
            }
            None => false,
        };

        // 1. Single-row Explorer-style panel header.
        self.show_header(ui, split, &p);

        // 2. Optional compact origin metadata strip.
        if !self.state.origin.is_empty() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.label(icons::rich(ui.ctx(), icons::GLOBE).size(11.0).color(p.weak));
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(self.state.origin.as_str())
                            .small()
                            .color(p.weak),
                    )
                    .truncate(),
                )
                .on_hover_text(&self.state.origin);
            });
        }

        // 3. Full error card when there is no previous response to preserve.
        if self.state.response.is_none()
            && let Some(error) = self.state.error.clone()
        {
            ui.add_space(4.0);
            let mut copy_err = false;
            theme::response_card_frame(&p).show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("response_error")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        theme::response_content_frame().show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.label(
                                    icons::rich(ui.ctx(), icons::ALERT_CIRCLE)
                                        .size(14.0)
                                        .color(p.danger),
                                );
                                ui.label(
                                    egui::RichText::new("Request failed")
                                        .strong()
                                        .color(p.danger),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let copy_icon = if copied_recently {
                                            icons::CHECK
                                        } else {
                                            icons::COPY
                                        };
                                        if theme::icon_button(
                                            ui,
                                            copy_icon,
                                            "Copy error",
                                            copied_recently,
                                            true,
                                            &p,
                                        )
                                        .on_hover_text(if copied_recently {
                                            "Copied!"
                                        } else {
                                            "Copy error message"
                                        })
                                        .clicked()
                                        {
                                            copy_err = true;
                                        }
                                    },
                                );
                            });
                            ui.add_space(4.0);
                            theme::hairline(ui, &p);
                            ui.add_space(6.0);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(error.as_str()).color(p.danger),
                                )
                                .selectable(true)
                                .wrap(),
                            );
                        });
                    });
            });
            if copy_err {
                self.copy_to_clipboard(ui.ctx(), error, now);
            }
            return;
        }

        // 4. Idle / pending state.
        if self.state.response.is_none() {
            ui.add_space(4.0);
            theme::response_card_frame(&p).show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("response_empty")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        theme::response_content_frame().show(ui, |ui| {
                            ui.vertical_centered(|ui| {
                                ui.add_space(20.0);
                                if self.state.pending {
                                    ui.spinner();
                                    ui.add_space(6.0);
                                    ui.label(
                                        egui::RichText::new("Waiting for response…")
                                            .strong()
                                            .color(p.text),
                                    );
                                    ui.label(
                                        egui::RichText::new("30 s timeout").small().color(p.weak),
                                    );
                                } else {
                                    ui.label(
                                        icons::rich(ui.ctx(), icons::INBOX)
                                            .size(22.0)
                                            .color(p.weak),
                                    );
                                    ui.add_space(6.0);
                                    ui.label(
                                        egui::RichText::new("No response yet")
                                            .strong()
                                            .color(p.text),
                                    );
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "Place the cursor in a request and press {}, or click Send.",
                                            theme::shortcut_label("Enter")
                                        ))
                                        .small()
                                        .color(p.weak),
                                    );
                                }
                            });
                        });
                    });
            });
            return;
        }

        // 4b. Non-destructive pre-send error banner above the preserved previous response.
        if let Some(error) = self.state.error.clone() {
            ui.add_space(4.0);
            let mut dismiss = false;
            let mut copy_err = false;
            egui::Frame::new()
                .fill(p.tint(p.danger, if p.dark { 26 } else { 18 }))
                .corner_radius(6)
                .stroke(Stroke::new(
                    1.0,
                    p.tint(p.danger, if p.dark { 110 } else { 90 }),
                ))
                .inner_margin(Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            if theme::danger_icon_button(
                                ui,
                                icons::X,
                                "Dismiss error",
                                Vec2::splat(20.0),
                                &p,
                            )
                            .on_hover_text("Dismiss error banner")
                            .clicked()
                            {
                                dismiss = true;
                            }
                            let copy_icon = if copied_recently {
                                icons::CHECK
                            } else {
                                icons::COPY
                            };
                            if theme::icon_button(
                                ui,
                                copy_icon,
                                "Copy error",
                                copied_recently,
                                true,
                                &p,
                            )
                            .on_hover_text(if copied_recently {
                                "Copied!"
                            } else {
                                "Copy error message"
                            })
                            .clicked()
                            {
                                copy_err = true;
                            }
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    ui.label(
                                        icons::rich(ui.ctx(), icons::ALERT_CIRCLE)
                                            .size(13.0)
                                            .color(p.danger),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(error.as_str())
                                                .small()
                                                .color(p.danger),
                                        )
                                        .selectable(true)
                                        .truncate(),
                                    )
                                    .on_hover_text(&error);
                                },
                            );
                        });
                    });
                });
            if copy_err {
                self.copy_to_clipboard(ui.ctx(), error, now);
            }
            if dismiss {
                self.state.dismiss_error();
            }
        }

        // 5. Sub-toolbar: segmented Body | Headers toggle + Explorer-style icon actions.
        ui.add_space(4.0);
        let has_json = self.json_tree.is_some();
        let showing_foldable_json =
            self.state.tab == ResponseTab::Body && has_json && !self.state.raw;
        let can_filter = showing_foldable_json
            || (self.state.tab == ResponseTab::Headers
                && self
                    .state
                    .response
                    .as_ref()
                    .is_some_and(|r| !r.headers.is_empty()));

        let copy_text = self.show_sub_toolbar(ui, &p, copied_recently, has_json, can_filter);
        if let Some(text) = copy_text {
            self.copy_to_clipboard(ui.ctx(), text, now);
        }

        // 6. Optional Explorer-style inline filter bar (independent per tab).
        let active_filter_open = match self.state.tab {
            ResponseTab::Body => self.body_filter_open,
            ResponseTab::Headers => self.headers_filter_open,
        };
        if active_filter_open && can_filter {
            ui.add_space(4.0);
            self.show_filter_bar(ui, &p, showing_foldable_json);
        }

        ui.add_space(4.0);

        // 7. Main content card.
        match self.state.tab {
            ResponseTab::Body => {
                if showing_foldable_json {
                    self.show_json_body_card(ui, &p, now);
                } else {
                    self.show_raw_body_card(ui, &p);
                }
            }
            ResponseTab::Headers => {
                self.show_headers_card(ui, &p, now);
            }
        }
    }

    fn show_header(&self, ui: &mut egui::Ui, split: &mut SplitDirection, p: &Palette) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            theme::section(ui, "Response");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let previous = *split;
                if theme::icon_button(
                    ui,
                    icons::PANEL_RIGHT,
                    "Vertical",
                    *split == SplitDirection::Vertical,
                    true,
                    p,
                )
                .on_hover_text("Vertical split · request on left, response on right")
                .clicked()
                {
                    *split = SplitDirection::Vertical;
                }
                if theme::icon_button(
                    ui,
                    icons::PANEL_BOTTOM,
                    "Horizontal",
                    *split == SplitDirection::Horizontal,
                    true,
                    p,
                )
                .on_hover_text("Horizontal split · request on top, response on bottom")
                .clicked()
                {
                    *split = SplitDirection::Horizontal;
                }
                if *split != previous {
                    ui.ctx().request_repaint();
                }

                ui.add_space(4.0);

                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if self.state.pending {
                        ui.spinner();
                        ui.add(
                            egui::Label::new(egui::RichText::new("Sending…").small().color(p.weak))
                                .truncate(),
                        )
                        .on_hover_text("Sending request… (30 s timeout)");
                    } else if let Some(response) = &self.state.response {
                        let color = theme::status_color(response.status, p);
                        theme::pill(
                            ui,
                            format!("{} {}", response.status, response.reason),
                            color,
                            p.tint(color, if p.dark { 44 } else { 30 }),
                        );
                        let elapsed_ms = response.elapsed.as_secs_f64() * 1000.0;
                        let size_text = format_bytes(response.body.len());
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!("{elapsed_ms:.0} ms · {size_text}"))
                                    .small()
                                    .color(p.weak),
                            )
                            .truncate(),
                        )
                        .on_hover_text(format!(
                            "{elapsed_ms:.1} ms · {} bytes",
                            response.body.len()
                        ));
                        if let Some(request_id) = &self.state.cached_as {
                            theme::pill(
                                ui,
                                format!("Cached as @{request_id}"),
                                p.accent,
                                p.tint(p.accent, if p.dark { 40 } else { 26 }),
                            );
                        }
                    }
                });
            });
        });
    }

    fn show_sub_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        copied_recently: bool,
        has_json: bool,
        can_filter: bool,
    ) -> Option<String> {
        let mut copy_text = None;
        let header_count = self.state.response.as_ref().map_or(0, |r| r.headers.len());

        let has_foldables = self
            .json_tree
            .as_deref()
            .is_some_and(JsonTree::has_foldable_nodes);
        let can_collapse = self
            .json_tree
            .as_ref()
            .is_some_and(|tree| tree.can_collapse_all(&self.collapsed));
        let can_expand = !self.collapsed.is_empty();

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (body_resp, headers_resp) = theme::segmented_toggle(
                ui,
                (icons::BRACES, "Body", self.state.tab == ResponseTab::Body),
                (
                    icons::LIST,
                    "Headers",
                    self.state.tab == ResponseTab::Headers,
                ),
                p,
            );
            if body_resp.on_hover_text("Response body").clicked() {
                self.state.tab = ResponseTab::Body;
            }
            if headers_resp
                .on_hover_text(format!("Response headers ({header_count})"))
                .clicked()
            {
                self.state.tab = ResponseTab::Headers;
            }

            if self.state.tab == ResponseTab::Headers && header_count > 0 {
                theme::pill(
                    ui,
                    header_count.to_string(),
                    p.weak,
                    p.tint(p.text, if p.dark { 20 } else { 12 }),
                );
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;

                let copy_icon = if copied_recently {
                    icons::CHECK
                } else {
                    icons::COPY
                };
                let copy_tip = if copied_recently {
                    "Copied!"
                } else if self.state.tab == ResponseTab::Body {
                    "Copy response body"
                } else {
                    "Copy response headers"
                };
                if theme::icon_button(ui, copy_icon, "Copy", copied_recently, true, p)
                    .on_hover_text(copy_tip)
                    .clicked()
                {
                    copy_text = self.state.copy_text();
                }

                if self.state.tab == ResponseTab::Body {
                    theme::vertical_hairline(ui, 14.0, p);

                    if has_json {
                        let raw_tip = if self.state.raw {
                            "Show formatted foldable JSON"
                        } else {
                            "Show exact raw response text"
                        };
                        if theme::icon_button(ui, icons::CODE, "Raw body", self.state.raw, true, p)
                            .on_hover_text(raw_tip)
                            .clicked()
                        {
                            self.state.raw = !self.state.raw;
                        }
                    }

                    let wrap_tip = if self.word_wrap {
                        "Disable word wrap"
                    } else {
                        "Wrap long lines to fit panel width"
                    };
                    if theme::icon_button(
                        ui,
                        icons::TEXT_WRAP,
                        "Word wrap",
                        self.word_wrap,
                        true,
                        p,
                    )
                    .on_hover_text(wrap_tip)
                    .clicked()
                    {
                        self.word_wrap = !self.word_wrap;
                        self.wrapped_heights = None;
                        self.raw_wrapped_heights = None;
                    }

                    if has_json && !self.state.raw {
                        if has_foldables {
                            if theme::icon_button(
                                ui,
                                icons::CHEVRONS_DOWN_UP,
                                "Collapse JSON",
                                false,
                                can_collapse,
                                p,
                            )
                            .on_hover_text("Collapse JSON nodes")
                            .clicked()
                                && let Some(tree) = &self.json_tree
                            {
                                for id in tree.collapse_all_targets() {
                                    self.collapsed.insert(id);
                                }
                                self.rows_dirty = true;
                            }

                            if theme::icon_button(
                                ui,
                                icons::CHEVRONS_UP_DOWN,
                                "Expand JSON",
                                false,
                                can_expand,
                                p,
                            )
                            .on_hover_text("Expand all JSON nodes")
                            .clicked()
                            {
                                self.collapsed.clear();
                                self.rows_dirty = true;
                            }
                        }

                        let filter_active =
                            self.body_filter_open || !self.body_filter_query.trim().is_empty();
                        if theme::icon_button(
                            ui,
                            icons::SEARCH,
                            "Filter response",
                            filter_active,
                            can_filter,
                            p,
                        )
                        .on_hover_text("Filter JSON keys and values")
                        .clicked()
                        {
                            self.toggle_filter();
                        }
                    }
                } else if self.state.tab == ResponseTab::Headers && header_count > 0 {
                    theme::vertical_hairline(ui, 14.0, p);
                    let filter_active =
                        self.headers_filter_open || !self.headers_filter_query.trim().is_empty();
                    if theme::icon_button(
                        ui,
                        icons::SEARCH,
                        "Filter response",
                        filter_active,
                        can_filter,
                        p,
                    )
                    .on_hover_text("Filter response headers")
                    .clicked()
                    {
                        self.toggle_filter();
                    }
                }
            });
        });

        copy_text
    }

    fn show_filter_bar(&mut self, ui: &mut egui::Ui, p: &Palette, filtering_json: bool) {
        let input_id = ui.make_persistent_id(("response_filter_input", filtering_json));
        let focused = ui.ctx().memory(|mem| mem.has_focus(input_id));
        let stroke_color = if focused { p.accent } else { p.border };

        // Compute match count for the subtle badge when query is non-empty.
        let match_count = if filtering_json {
            let trimmed = self.body_filter_query.trim();
            if !trimmed.is_empty() {
                self.ensure_visible_rows();
                Some(self.visible_rows.iter().filter(|r| r.matched).count())
            } else {
                None
            }
        } else {
            let trimmed = self.headers_filter_query.trim();
            if !trimmed.is_empty() {
                self.state.response.as_ref().map(|r| {
                    r.headers
                        .iter()
                        .filter(|(k, v)| {
                            contains_ascii_case_insensitive(k, trimmed)
                                || contains_ascii_case_insensitive(v, trimmed)
                        })
                        .count()
                })
            } else {
                None
            }
        };

        let badge_label = match_count.map(|count| {
            if count == 1 {
                "1 match".to_owned()
            } else {
                format!("{count} matches")
            }
        });

        let hint = if filtering_json {
            "Filter JSON keys or values…"
        } else {
            "Filter headers…"
        };

        egui::Frame::new()
            .fill(p.text_edit)
            .corner_radius(6)
            .stroke(Stroke::new(1.0, stroke_color))
            .inner_margin(Margin::symmetric(6, 3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.label(
                        icons::rich(ui.ctx(), icons::SEARCH)
                            .size(12.5)
                            .color(if focused { p.accent } else { p.weak }),
                    );

                    let badge_reserve = badge_label
                        .as_deref()
                        .map_or(0.0, |label| theme::pill_size(ui, label).x + 6.0);
                    let clear_btn_width = 18.0;
                    let edit_width =
                        (ui.available_width() - badge_reserve - clear_btn_width - 8.0).max(40.0);
                    let query = if filtering_json {
                        &mut self.body_filter_query
                    } else {
                        &mut self.headers_filter_query
                    };
                    let prev_query = query.clone();
                    let output = egui::TextEdit::singleline(query)
                        .id(input_id)
                        .frame(egui::Frame::NONE)
                        .hint_text(egui::RichText::new(hint).color(p.weak))
                        .desired_width(edit_width)
                        .show(ui);

                    let changed = *query != prev_query;
                    if changed && filtering_json {
                        self.rows_dirty = true;
                    }

                    if self.focus_filter {
                        output.response.request_focus();
                        self.focus_filter = false;
                    }

                    let mut close_and_clear = (output.response.has_focus()
                        || output.response.lost_focus())
                        && ui
                            .ctx()
                            .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let clear_resp = ui.add(
                            egui::Button::new(
                                icons::rich(ui.ctx(), icons::X).size(12.0).color(p.weak),
                            )
                            .frame(false)
                            .min_size(Vec2::splat(16.0)),
                        );
                        clear_resp.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                ui.is_enabled(),
                                "Close filter",
                            )
                        });
                        if clear_resp.on_hover_text("Clear and close filter").clicked() {
                            close_and_clear = true;
                        }

                        if let (Some(count), Some(label)) = (match_count, badge_label) {
                            let (fg, bg) = if count > 0 {
                                (p.accent, p.tint(p.accent, if p.dark { 36 } else { 22 }))
                            } else {
                                (p.weak, p.tint(p.text, if p.dark { 18 } else { 10 }))
                            };
                            theme::pill(ui, label, fg, bg);
                        }
                    });

                    if close_and_clear {
                        if filtering_json {
                            self.body_filter_query.clear();
                            self.body_filter_open = false;
                            self.rows_dirty = true;
                        } else {
                            self.headers_filter_query.clear();
                            self.headers_filter_open = false;
                        }
                    }
                });
            });
    }

    fn show_json_body_card(&mut self, ui: &mut egui::Ui, p: &Palette, now: f64) {
        self.ensure_visible_rows();

        let mut action: Option<JsonRowAction> = None;
        let mut clear_filter_clicked = false;
        let cached_as = self.state.cached_as.clone();
        let colors = highlight::json_colors(p.dark);
        let mono_font = egui::TextStyle::Monospace.resolve(ui.style());
        let line_num_font = FontId::monospace((mono_font.size - 1.5).max(10.5));

        theme::response_card_frame(p).show(ui, |ui| {
            if self.visible_rows.is_empty() {
                egui::ScrollArea::vertical()
                    .id_salt("response_content_empty_filter")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        theme::response_content_frame().show(ui, |ui| {
                            ui.vertical_centered(|ui| {
                                ui.add_space(20.0);
                                ui.label(
                                    icons::rich(ui.ctx(), icons::SEARCH)
                                        .size(22.0)
                                        .color(p.weak),
                                );
                                ui.add_space(6.0);
                                ui.label(
                                    egui::RichText::new("No matching JSON fields")
                                        .strong()
                                        .color(p.text),
                                );
                                ui.label(
                                    egui::RichText::new("Try a different key or value query.")
                                        .small()
                                        .color(p.weak),
                                );
                                ui.add_space(8.0);
                                if ui.add(egui::Button::new("Clear filter").small()).clicked() {
                                    clear_filter_clicked = true;
                                }
                            });
                        });
                    });
                return;
            }

            let Some(tree) = &self.json_tree else {
                return;
            };

            let digits = tree.total_lines().to_string().len().max(2);
            let char_w = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap("0".to_owned(), mono_font.clone(), p.text)
                    .size()
                    .x
                    .max(7.0)
            });
            let line_num_w = (digits as f32 * char_w).max(20.0);
            let gutter_w = 4.0 + line_num_w + 6.0 + CHEVRON_SLOT + 4.0;
            let content_min_w = gutter_w + (self.max_row_chars as f32) * char_w + 24.0;
            let total_rows = self.visible_rows.len();

            if self.word_wrap {
                let font_bits = mono_font.size.to_bits();
                egui::ScrollArea::vertical()
                    .id_salt("response_content_wrapped")
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport| {
                        theme::response_content_frame().show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let row_width = ui.available_width().max(80.0);
                            let width_px = row_width.round() as u32;
                            let dragging = ui.ctx().input(|i| i.pointer.any_down());
                            let fast_drag = dragging && total_rows > 256;
                            let needs_rebuild = self.wrapped_heights.as_ref().is_none_or(|cache| {
                                cache.width_px != width_px
                                    || cache.font_bits != font_bits
                                    || cache.prefix_y.len() != total_rows + 1
                                    || (!fast_drag && !cache.exact)
                            });
                            if needs_rebuild {
                                let (prefix_y, exact) = if fast_drag {
                                    (
                                        estimate_wrapped_prefix_y(
                                            tree,
                                            &self.visible_rows,
                                            gutter_w,
                                            row_width,
                                            char_w,
                                        ),
                                        false,
                                    )
                                } else {
                                    (
                                        compute_wrapped_prefix_y(
                                            ui,
                                            tree,
                                            &self.visible_rows,
                                            &colors,
                                            &mono_font,
                                            gutter_w,
                                            row_width,
                                            char_w,
                                        ),
                                        true,
                                    )
                                };
                                self.wrapped_heights = Some(WrappedHeightCache {
                                    width_px,
                                    font_bits,
                                    exact,
                                    prefix_y,
                                });
                            }
                            let prefix_y = &self.wrapped_heights.as_ref().unwrap().prefix_y;
                            let total_h = *prefix_y.last().unwrap_or(&0.0);

                            let top_pad = 8.0_f32;
                            let view_top = (viewport.min.y - top_pad).max(0.0);
                            let view_bottom = (viewport.max.y - top_pad).max(view_top);
                            let first_row = prefix_y
                                .partition_point(|&y| y <= view_top)
                                .saturating_sub(1)
                                .min(total_rows);
                            let last_row = (prefix_y.partition_point(|&y| y < view_bottom) + 1)
                                .max((first_row + 1).min(total_rows))
                                .min(total_rows);

                            let top_space = prefix_y[first_row];
                            if top_space > 0.0 {
                                ui.allocate_exact_size(
                                    Vec2::new(row_width, top_space),
                                    Sense::hover(),
                                );
                            }

                            let render_ctx = JsonRowRenderCtx {
                                tree,
                                p,
                                colors: &colors,
                                mono_font: &mono_font,
                                line_num_font: &line_num_font,
                                line_num_w,
                                row_width,
                                word_wrap: true,
                                cached_as: cached_as.as_deref(),
                            };

                            for row in &self.visible_rows[first_row..last_row] {
                                if let Some(row_action) = show_json_row(ui, row, &render_ctx) {
                                    action = Some(row_action);
                                }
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
            } else {
                egui::ScrollArea::both()
                    .id_salt("response_content")
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport| {
                        theme::response_content_frame().show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let row_width = ui.available_width().max(content_min_w);

                            let top_pad = 8.0_f32;
                            let first_row = (((viewport.min.y - top_pad) / JSON_ROW_HEIGHT)
                                .floor()
                                .max(0.0) as usize)
                                .min(total_rows);
                            let last_row = ((((viewport.max.y - top_pad) / JSON_ROW_HEIGHT)
                                .ceil()
                                .max(0.0) as usize)
                                + 1)
                            .max((first_row + 1).min(total_rows))
                            .min(total_rows);

                            if first_row > 0 {
                                ui.allocate_exact_size(
                                    Vec2::new(row_width, first_row as f32 * JSON_ROW_HEIGHT),
                                    Sense::hover(),
                                );
                            }

                            let render_ctx = JsonRowRenderCtx {
                                tree,
                                p,
                                colors: &colors,
                                mono_font: &mono_font,
                                line_num_font: &line_num_font,
                                line_num_w,
                                row_width,
                                word_wrap: false,
                                cached_as: cached_as.as_deref(),
                            };

                            for row in &self.visible_rows[first_row..last_row] {
                                if let Some(row_action) = show_json_row(ui, row, &render_ctx) {
                                    action = Some(row_action);
                                }
                            }

                            if last_row < total_rows {
                                ui.allocate_exact_size(
                                    Vec2::new(
                                        row_width,
                                        (total_rows - last_row) as f32 * JSON_ROW_HEIGHT,
                                    ),
                                    Sense::hover(),
                                );
                            }
                        });
                    });
            }
        });

        if clear_filter_clicked {
            self.body_filter_query.clear();
            self.focus_filter = true;
            self.rows_dirty = true;
        }

        if let Some(action) = action {
            match action {
                JsonRowAction::Toggle(id) => {
                    if !self.collapsed.remove(&id) {
                        self.collapsed.insert(id);
                    }
                    self.rows_dirty = true;
                }
                JsonRowAction::CollapseChildren(id) => {
                    if let Some(tree) = &self.json_tree {
                        self.collapsed.remove(&id);
                        for desc in tree.foldable_descendants(id) {
                            self.collapsed.insert(desc);
                        }
                        self.rows_dirty = true;
                    }
                }
                JsonRowAction::ExpandSubtree(id) => {
                    if let Some(tree) = &self.json_tree {
                        self.collapsed.remove(&id);
                        for desc in tree.foldable_descendants(id) {
                            self.collapsed.remove(&desc);
                        }
                        self.rows_dirty = true;
                    }
                }
                JsonRowAction::CollapseAll => {
                    if let Some(tree) = &self.json_tree {
                        for id in tree.collapse_all_targets() {
                            self.collapsed.insert(id);
                        }
                        self.rows_dirty = true;
                    }
                }
                JsonRowAction::ExpandAll => {
                    self.collapsed.clear();
                    self.rows_dirty = true;
                }
                JsonRowAction::CopyText(text) => {
                    self.copy_to_clipboard(ui.ctx(), text, now);
                }
            }
        }
    }

    fn show_raw_body_card(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let mono_font = egui::TextStyle::Monospace.resolve(ui.style());
        let line_h = ui.ctx().fonts_mut(|f| f.row_height(&mono_font)).max(16.0);
        let char_w = ui
            .ctx()
            .fonts_mut(|f| f.glyph_width(&mono_font, '0').max(7.0));

        theme::response_card_frame(p).show(ui, |ui| {
            if self.state.body_text.is_empty() {
                egui::ScrollArea::vertical()
                    .id_salt("response_content_raw_empty")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        theme::response_content_frame().show(ui, |ui| {
                            if self.state.binary {
                                theme::pill(
                                    ui,
                                    "Binary/non-UTF-8 body · hex preview (first 4096 bytes)",
                                    p.warning,
                                    p.tint(p.warning, if p.dark { 38 } else { 24 }),
                                );
                                ui.add_space(6.0);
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
                // Small wrapped bodies render directly so selection & layout stay effortless;
                // large multi-line wrapped bodies virtualize via cached prefix heights.
                if total_lines <= 128 && self.state.body_text.len() <= 64 * 1024 {
                    egui::ScrollArea::vertical()
                        .id_salt("response_content_raw_wrapped")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            theme::response_content_frame().show(ui, |ui| {
                                if self.state.binary {
                                    theme::pill(
                                        ui,
                                        "Binary/non-UTF-8 body · hex preview (first 4096 bytes)",
                                        p.warning,
                                        p.tint(p.warning, if p.dark { 38 } else { 24 }),
                                    );
                                    ui.add_space(6.0);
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
                        .id_salt("response_content_raw_wrapped")
                        .auto_shrink([false, false])
                        .show_viewport(ui, |ui, viewport| {
                            theme::response_content_frame().show(ui, |ui| {
                                let header_offset = if self.state.binary {
                                    theme::pill(
                                        ui,
                                        "Binary/non-UTF-8 body · hex preview (first 4096 bytes)",
                                        p.warning,
                                        p.tint(p.warning, if p.dark { 38 } else { 24 }),
                                    );
                                    ui.add_space(6.0);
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
                    .id_salt("response_content_raw")
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport| {
                        theme::response_content_frame().show(ui, |ui| {
                            let header_offset = if self.state.binary {
                                theme::pill(
                                    ui,
                                    "Binary/non-UTF-8 body · hex preview (first 4096 bytes)",
                                    p.warning,
                                    p.tint(p.warning, if p.dark { 38 } else { 24 }),
                                );
                                ui.add_space(6.0);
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

    fn show_headers_card(&mut self, ui: &mut egui::Ui, p: &Palette, now: f64) {
        let key_color = highlight::json_colors(p.dark).key;
        let mut copy_text: Option<String> = None;
        let mut clear_filter_clicked = false;

        if let Some(response) = &self.state.response {
            let url = response.url.as_str();
            let headers = response.headers.as_slice();
            let query = self.headers_filter_query.trim();
            let filtered: Vec<&(String, String)> = if query.is_empty() {
                headers.iter().collect()
            } else {
                headers
                    .iter()
                    .filter(|(name, value)| {
                        contains_ascii_case_insensitive(name, query)
                            || contains_ascii_case_insensitive(value, query)
                    })
                    .collect()
            };

            theme::response_card_frame(p).show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("response_headers")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        theme::response_content_frame().show(ui, |ui| {
                            // URL bar preserving exact `URL: <url>` selectable label.
                            ui.horizontal(|ui| {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if theme::icon_button(
                                            ui,
                                            icons::COPY,
                                            "Copy URL",
                                            false,
                                            true,
                                            p,
                                        )
                                        .on_hover_text("Copy response URL")
                                        .clicked()
                                        {
                                            copy_text = Some(url.to_owned());
                                        }
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(format!("URL: {url}"))
                                                            .monospace()
                                                            .small()
                                                            .color(p.weak),
                                                    )
                                                    .selectable(true)
                                                    .truncate(),
                                                )
                                                .on_hover_text(url);
                                            },
                                        );
                                    },
                                );
                            });

                            ui.add_space(6.0);

                            if headers.is_empty() {
                                ui.vertical_centered(|ui| {
                                    ui.add_space(16.0);
                                    ui.label(
                                        egui::RichText::new("No response headers")
                                            .small()
                                            .color(p.weak),
                                    );
                                });
                                return;
                            }

                            if filtered.is_empty() {
                                ui.vertical_centered(|ui| {
                                    ui.add_space(16.0);
                                    ui.label(
                                        icons::rich(ui.ctx(), icons::SEARCH)
                                            .size(20.0)
                                            .color(p.weak),
                                    );
                                    ui.add_space(4.0);
                                    ui.label(
                                        egui::RichText::new("No matching headers")
                                            .strong()
                                            .color(p.text),
                                    );
                                    ui.add_space(6.0);
                                    if ui.add(egui::Button::new("Clear filter").small()).clicked() {
                                        clear_filter_clicked = true;
                                    }
                                });
                                return;
                            }

                            let total_w = ui.available_width().max(180.0);
                            let inner_w = (total_w - 2.0 - 16.0).max(150.0);
                            let item_gap = ui.spacing().item_spacing.x;
                            let sep_w = 1.0;
                            let action_w = 22.0;
                            let fixed_w = sep_w + action_w + item_gap * 3.0;
                            let name_w = (inner_w * 0.34)
                                .clamp(90.0, 240.0)
                                .min((inner_w - fixed_w - 50.0).max(50.0));
                            let val_w = (inner_w - fixed_w - name_w).max(50.0);

                            theme::card_table_frame(p).show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;

                                theme::table_header_frame(p).show(ui, |ui| {
                                    ui.set_min_width(inner_w);
                                    ui.horizontal(|ui| {
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(name_w, 16.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.set_width(name_w);
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new("HEADER")
                                                            .small()
                                                            .strong()
                                                            .color(p.weak),
                                                    )
                                                    .truncate(),
                                                );
                                            },
                                        );
                                        let (sep_rect, _) = ui.allocate_exact_size(
                                            Vec2::new(sep_w, 14.0),
                                            Sense::hover(),
                                        );
                                        ui.painter().vline(
                                            sep_rect.center().x,
                                            sep_rect.y_range(),
                                            Stroke::new(1.0, p.border),
                                        );
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(val_w, 16.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.set_width(val_w);
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new("VALUE")
                                                            .small()
                                                            .strong()
                                                            .color(p.weak),
                                                    )
                                                    .truncate(),
                                                );
                                            },
                                        );
                                        ui.allocate_exact_size(
                                            Vec2::new(action_w, 16.0),
                                            Sense::hover(),
                                        );
                                    });
                                });

                                for (row_idx, (name, value)) in filtered.into_iter().enumerate() {
                                    theme::hairline(ui, p);
                                    let row_bg_idx = ui.painter().add(egui::Shape::Noop);
                                    let row_h = ui.spacing().interact_size.y;
                                    let mut sep_x = 0.0_f32;
                                    let row_scope = ui.scope_builder(
                                        egui::UiBuilder::new()
                                            .id_salt(("resp_hdr_row", row_idx))
                                            .sense(Sense::hover()),
                                        |ui| {
                                            theme::table_row_frame().show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    ui.allocate_ui_with_layout(
                                                        Vec2::new(name_w, row_h),
                                                        egui::Layout::left_to_right(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.set_width(name_w);
                                                            ui.add(
                                                                egui::Label::new(
                                                                    egui::RichText::new(name)
                                                                        .monospace()
                                                                        .color(key_color),
                                                                )
                                                                .selectable(true)
                                                                .truncate(),
                                                            )
                                                            .on_hover_text(name);
                                                        },
                                                    );

                                                    let (sep_rect, _) = ui.allocate_exact_size(
                                                        Vec2::new(sep_w, row_h),
                                                        Sense::hover(),
                                                    );
                                                    sep_x = sep_rect.center().x;

                                                    ui.allocate_ui_with_layout(
                                                        Vec2::new(val_w, row_h),
                                                        egui::Layout::left_to_right(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.set_width(val_w);
                                                            ui.add(
                                                                egui::Label::new(
                                                                    egui::RichText::new(value)
                                                                        .monospace()
                                                                        .color(p.text),
                                                                )
                                                                .selectable(true)
                                                                .wrap(),
                                                            );
                                                        },
                                                    );

                                                    if theme::icon_button(
                                                        ui,
                                                        icons::COPY,
                                                        &format!("Copy {name}"),
                                                        false,
                                                        true,
                                                        p,
                                                    )
                                                    .on_hover_text(format!("Copy {name} value"))
                                                    .clicked()
                                                    {
                                                        copy_text = Some(value.clone());
                                                    }
                                                });
                                            });
                                        },
                                    );

                                    let row_rect = row_scope.response.rect;
                                    // Span the column divider across the full wrapped row height.
                                    ui.painter().vline(
                                        sep_x,
                                        row_rect.y_range(),
                                        Stroke::new(1.0, p.border),
                                    );

                                    if row_scope.response.hovered() {
                                        ui.painter().set(
                                            row_bg_idx,
                                            egui::Shape::rect_filled(
                                                row_rect,
                                                CornerRadius::ZERO,
                                                p.tint(p.text, if p.dark { 10 } else { 7 }),
                                            ),
                                        );
                                    }
                                }
                            });
                        });
                    });
            });
        }

        if clear_filter_clicked {
            self.headers_filter_query.clear();
            self.focus_filter = true;
        }
        if let Some(text) = copy_text {
            self.copy_to_clipboard(ui.ctx(), text, now);
        }
    }
}

struct JsonRowRenderCtx<'a> {
    tree: &'a JsonTree,
    p: &'a Palette,
    colors: &'a highlight::JsonColors,
    mono_font: &'a FontId,
    line_num_font: &'a FontId,
    line_num_w: f32,
    row_width: f32,
    word_wrap: bool,
    cached_as: Option<&'a str>,
}

enum PreLaidRow {
    Simple {
        galley: Arc<egui::Galley>,
    },
    Collapsed {
        prefix_galley: Arc<egui::Galley>,
        badge_galley: Arc<egui::Galley>,
        badge_size: Vec2,
        close_galley: Arc<egui::Galley>,
        stacked: bool,
    },
}

fn index_raw_lines(text: &str) -> (Vec<Range<usize>>, usize) {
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

fn estimate_wrapped_prefix_y(
    tree: &JsonTree,
    rows: &[JsonRow],
    gutter_w: f32,
    row_width: f32,
    char_w: f32,
) -> Vec<f32> {
    let mut prefix = Vec::with_capacity(rows.len() + 1);
    prefix.push(0.0);
    let mut y = 0.0_f32;
    for row in rows {
        let max_text_w = (row_width - gutter_w - (row.depth as f32) * JSON_INDENT - 6.0).max(40.0);
        let row_h = match row.kind {
            JsonRowKind::ContainerClose => JSON_ROW_HEIGHT,
            _ => {
                let est_chars = tree.row_fast_ascii_len(row).unwrap_or(64);
                let est_px = (est_chars as f32) * char_w;
                if est_px + 24.0 <= max_text_w {
                    JSON_ROW_HEIGHT
                } else {
                    let wrapped = (est_px / max_text_w).ceil().max(1.0);
                    (wrapped * (JSON_ROW_HEIGHT - 2.0) + 4.0).max(JSON_ROW_HEIGHT)
                }
            }
        };
        y += row_h;
        prefix.push(y);
    }
    prefix
}

fn build_row_job(
    node: &posterman_core::json_tree::JsonNode,
    kind: JsonRowKind,
    font: &FontId,
    colors: &highlight::JsonColors,
    wrap_width: f32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    if wrap_width.is_finite() {
        job.wrap = TextWrapping::wrap_at_width(wrap_width);
    }
    match kind {
        JsonRowKind::ContainerOpen { .. } => {
            append_key_prefix(&mut job, node, font, colors);
            let open_ch = if node.is_object() { "{" } else { "[" };
            job.append(open_ch, 0.0, TextFormat::simple(font.clone(), colors.plain));
        }
        JsonRowKind::ContainerClose => {
            let close_str = close_token(node.is_object(), node.has_trailing_comma);
            job.append(
                close_str,
                0.0,
                TextFormat::simple(font.clone(), colors.plain),
            );
        }
        JsonRowKind::Leaf => {
            append_key_prefix(&mut job, node, font, colors);
            if let Some(val_str) = node.scalar_display() {
                let val_color = match &node.kind {
                    JsonNodeKind::String(_) => colors.string,
                    JsonNodeKind::Number(_) => colors.number,
                    JsonNodeKind::Bool(_) | JsonNodeKind::Null => colors.keyword,
                    JsonNodeKind::Object { .. } | JsonNodeKind::Array { .. } => colors.plain,
                };
                job.append(val_str, 0.0, TextFormat::simple(font.clone(), val_color));
            }
            if node.has_trailing_comma {
                job.append(",", 0.0, TextFormat::simple(font.clone(), colors.plain));
            }
        }
    }
    job
}

fn close_token(is_object: bool, has_trailing_comma: bool) -> &'static str {
    match (is_object, has_trailing_comma) {
        (true, true) => "},",
        (true, false) => "}",
        (false, true) => "],",
        (false, false) => "]",
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_wrapped_prefix_y(
    ui: &egui::Ui,
    tree: &JsonTree,
    rows: &[JsonRow],
    colors: &highlight::JsonColors,
    mono_font: &FontId,
    gutter_w: f32,
    row_width: f32,
    char_w: f32,
) -> Vec<f32> {
    let mut prefix = Vec::with_capacity(rows.len() + 1);
    prefix.push(0.0);
    let mut y = 0.0_f32;
    let badge_font = FontId::proportional(10.5);

    for row in rows {
        let max_text_w = (row_width - gutter_w - (row.depth as f32) * JSON_INDENT - 6.0).max(40.0);
        let row_h = match tree.node(row.node_id) {
            None => JSON_ROW_HEIGHT,
            Some(_) if matches!(row.kind, JsonRowKind::ContainerClose) => JSON_ROW_HEIGHT,
            Some(node) => {
                // O(1) zero-allocation fast path for short ASCII lines that fit comfortably on one line.
                if let Some(ascii_len) = tree.row_fast_ascii_len(row)
                    && (ascii_len as f32) * char_w + 24.0 <= max_text_w
                {
                    JSON_ROW_HEIGHT
                } else if matches!(row.kind, JsonRowKind::ContainerOpen { collapsed: true }) {
                    let prefix_job = build_row_job(node, row.kind, mono_font, colors, max_text_w);
                    let prefix_galley = ui.ctx().fonts_mut(|f| f.layout_job(prefix_job));
                    let summary_text =
                        format!("… {}", node.collapsed_summary().unwrap_or_default());
                    let badge_size = ui.ctx().fonts_mut(|f| {
                        f.layout_no_wrap(summary_text, badge_font.clone(), colors.plain)
                            .size()
                    }) + Vec2::new(10.0, 3.0);
                    let close_w = char_w * 2.0;
                    let fits_inline = prefix_galley.rows.len() <= 1
                        && prefix_galley.size().x + 5.0 + badge_size.x + 5.0 + close_w
                            <= max_text_w;
                    if fits_inline {
                        JSON_ROW_HEIGHT
                    } else {
                        (prefix_galley.size().y + 2.0 + badge_size.y + 4.0).max(JSON_ROW_HEIGHT)
                    }
                } else {
                    let job = build_row_job(node, row.kind, mono_font, colors, max_text_w);
                    let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
                    (galley.size().y + 4.0).max(JSON_ROW_HEIGHT)
                }
            }
        };
        y += row_h;
        prefix.push(y);
    }
    prefix
}

fn show_json_row(
    ui: &mut egui::Ui,
    row: &JsonRow,
    ctx: &JsonRowRenderCtx<'_>,
) -> Option<JsonRowAction> {
    let node = ctx.tree.node(row.node_id)?;
    let p = ctx.p;
    let is_container_open = matches!(row.kind, JsonRowKind::ContainerOpen { .. });
    let gutter_w = 4.0 + ctx.line_num_w + 6.0 + CHEVRON_SLOT + 4.0;
    let max_text_w = if ctx.word_wrap {
        (ctx.row_width - gutter_w - (row.depth as f32) * JSON_INDENT - 6.0).max(40.0)
    } else {
        f32::INFINITY
    };

    // Pre-lay out text content so wrapped rows allocate their exact height.
    let badge_font = FontId::proportional(10.5);
    let (pre_laid, row_h) = match row.kind {
        JsonRowKind::ContainerOpen { collapsed: true } => {
            let prefix_job = build_row_job(node, row.kind, ctx.mono_font, ctx.colors, max_text_w);
            let prefix_galley = ui.ctx().fonts_mut(|f| f.layout_job(prefix_job));
            let summary_text = format!("… {}", node.collapsed_summary().unwrap_or_default());
            let badge_galley = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(summary_text, badge_font.clone(), egui::Color32::PLACEHOLDER)
            });
            let badge_size = badge_galley.size() + Vec2::new(10.0, 3.0);
            let close_str = close_token(node.is_object(), node.has_trailing_comma);
            let close_galley = ui.ctx().fonts_mut(|f| {
                f.layout_no_wrap(
                    close_str.to_owned(),
                    ctx.mono_font.clone(),
                    ctx.colors.plain,
                )
            });
            let stacked = ctx.word_wrap
                && (prefix_galley.rows.len() > 1
                    || prefix_galley.size().x + 5.0 + badge_size.x + 5.0 + close_galley.size().x
                        > max_text_w);
            let h = if stacked {
                (prefix_galley.size().y + 2.0 + badge_size.y + 4.0).max(JSON_ROW_HEIGHT)
            } else {
                JSON_ROW_HEIGHT
            };
            (
                PreLaidRow::Collapsed {
                    prefix_galley,
                    badge_galley,
                    badge_size,
                    close_galley,
                    stacked,
                },
                h,
            )
        }
        _ => {
            let job = build_row_job(node, row.kind, ctx.mono_font, ctx.colors, max_text_w);
            let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
            let h = if ctx.word_wrap {
                (galley.size().y + 4.0).max(JSON_ROW_HEIGHT)
            } else {
                JSON_ROW_HEIGHT
            };
            (PreLaidRow::Simple { galley }, h)
        }
    };

    let (rect, response) = ui.allocate_exact_size(Vec2::new(ctx.row_width, row_h), Sense::click());
    let hovered = response.hovered();
    let response = if is_container_open {
        response
    } else {
        response.on_hover_cursor(CursorIcon::Default)
    };

    let painter = ui.painter();

    // Row background (matched accent highlight or Explorer-style subtle hover fill).
    if row.matched {
        painter.rect_filled(
            rect,
            CornerRadius::same(4),
            p.tint(p.accent, if p.dark { 30 } else { 20 }),
        );
        let bar = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 1.0, rect.top() + 3.0),
            egui::pos2(rect.left() + 3.5, rect.bottom() - 3.0),
        );
        painter.rect_filled(bar, CornerRadius::same(2), p.accent);
    } else if hovered {
        painter.rect_filled(
            rect,
            CornerRadius::same(4),
            p.tint(p.text, if p.dark { 14 } else { 10 }),
        );
    }
    if is_container_open {
        theme::paint_focus_ring(painter, rect, CornerRadius::same(4), &response, p);
    }

    // Align line number and chevron with the first visual line of the row.
    let first_cy = rect.top() + JSON_ROW_HEIGHT / 2.0;

    // 1. Dimmed right-aligned line number gutter.
    let line_str = row.line_number.to_string();
    let line_color = p.tint(p.weak, if p.dark { 140 } else { 165 });
    let line_galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(line_str, ctx.line_num_font.clone(), line_color));
    let line_right = rect.left() + 4.0 + ctx.line_num_w;
    painter.galley(
        egui::pos2(
            line_right - line_galley.size().x,
            first_cy - line_galley.size().y / 2.0,
        ),
        line_galley,
        line_color,
    );

    // 2. Fold chevron slot.
    let chevron_left = line_right + 6.0;
    if let JsonRowKind::ContainerOpen { collapsed } = row.kind {
        let chevron_rect = egui::Rect::from_center_size(
            egui::pos2(chevron_left + CHEVRON_SLOT / 2.0, first_cy),
            Vec2::splat(16.0),
        );
        if hovered {
            painter.rect_filled(
                chevron_rect,
                CornerRadius::same(4),
                p.tint(p.text, if p.dark { 22 } else { 14 }),
            );
        }
        let glyph = if collapsed {
            icons::CHEVRON_RIGHT
        } else {
            icons::CHEVRON_DOWN
        };
        let chevron_color = if collapsed {
            p.accent
        } else if hovered {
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

    // 3. Explorer-style vertical indent guides (full row height even when wrapped).
    let content_x = chevron_left + CHEVRON_SLOT + 4.0;
    if row.depth > 0 {
        let guide_color = p.tint(p.border, if p.dark { 140 } else { 165 });
        let y_range = rect.top()..=rect.bottom();
        for level in 0..row.depth {
            let gx = content_x + (level as f32) * JSON_INDENT + 4.0;
            painter.vline(gx, y_range.clone(), Stroke::new(1.0, guide_color));
        }
    }

    // 4. Syntax-highlighted JSON line (+ collapsed summary pill when folded).
    let text_x = content_x + (row.depth as f32) * JSON_INDENT;
    match pre_laid {
        PreLaidRow::Collapsed {
            prefix_galley,
            badge_galley,
            badge_size,
            close_galley,
            stacked,
        } => {
            let badge_fg = if hovered { p.accent } else { p.weak };
            let badge_bg = if hovered {
                p.tint(p.accent, if p.dark { 40 } else { 26 })
            } else {
                p.tint(p.text, if p.dark { 22 } else { 14 })
            };

            if stacked {
                let prefix_y = rect.top() + 2.0;
                let prefix_h = prefix_galley.size().y;
                painter.galley(
                    egui::pos2(text_x, prefix_y),
                    prefix_galley,
                    ctx.colors.plain,
                );
                let second_y = prefix_y + prefix_h + 2.0;
                let badge_rect =
                    egui::Rect::from_min_size(egui::pos2(text_x, second_y), badge_size);
                painter.rect_filled(badge_rect, CornerRadius::same(4), badge_bg);
                painter.galley(
                    badge_rect.left_top()
                        + Vec2::new(5.0, (badge_size.y - badge_galley.size().y) / 2.0),
                    badge_galley,
                    badge_fg,
                );
                painter.galley(
                    egui::pos2(
                        badge_rect.right() + 5.0,
                        badge_rect.center().y - close_galley.size().y / 2.0,
                    ),
                    close_galley,
                    ctx.colors.plain,
                );
            } else {
                let mut x = text_x;
                let prefix_w = prefix_galley.size().x;
                painter.galley(
                    egui::pos2(x, first_cy - prefix_galley.size().y / 2.0),
                    prefix_galley,
                    ctx.colors.plain,
                );
                x += prefix_w + 5.0;
                let badge_rect = egui::Rect::from_min_size(
                    egui::pos2(x, first_cy - badge_size.y / 2.0),
                    badge_size,
                );
                painter.rect_filled(badge_rect, CornerRadius::same(4), badge_bg);
                painter.galley(
                    badge_rect.left_top()
                        + Vec2::new(5.0, (badge_size.y - badge_galley.size().y) / 2.0),
                    badge_galley,
                    badge_fg,
                );
                x += badge_size.x + 5.0;
                painter.galley(
                    egui::pos2(x, first_cy - close_galley.size().y / 2.0),
                    close_galley,
                    ctx.colors.plain,
                );
            }
        }
        PreLaidRow::Simple { galley } => {
            let text_y = if galley.rows.len() <= 1 {
                first_cy - galley.size().y / 2.0
            } else {
                rect.top() + 2.0
            };
            painter.galley(egui::pos2(text_x, text_y), galley, ctx.colors.plain);
        }
    }

    // 5. Accessible WidgetInfo (computed lazily only when queried) & interaction.
    response.widget_info(|| {
        let row_label = ctx.tree.row_display_text(row);
        egui::WidgetInfo::labeled(
            if is_container_open {
                egui::WidgetType::Button
            } else {
                egui::WidgetType::Label
            },
            ui.is_enabled(),
            &row_label,
        )
    });

    let mut action = None;
    if is_container_open && response.clicked() {
        action = Some(JsonRowAction::Toggle(row.node_id));
    }

    // 6. Explorer-style right-click context menu.
    response.context_menu(|ui| {
        if ui.button("Copy value").clicked() {
            action = Some(JsonRowAction::CopyText(ctx.tree.copy_value(row.node_id)));
            ui.close();
        }
        if let Some(key) = &node.key
            && ui.button("Copy key").clicked()
        {
            action = Some(JsonRowAction::CopyText(key.clone()));
            ui.close();
        }
        let path = ctx.tree.json_path(row.node_id);
        if ui.button("Copy path").clicked() {
            action = Some(JsonRowAction::CopyText(path.clone()));
            ui.close();
        }
        if let Some(req_id) = ctx.cached_as
            && ui.button("Copy response ref").clicked()
        {
            let expr = if path == "$" {
                format!("{{{{{req_id}.response.body}}}}")
            } else {
                format!("{{{{{req_id}.response.body.{path}}}}}")
            };
            action = Some(JsonRowAction::CopyText(expr));
            ui.close();
        }

        if let JsonRowKind::ContainerOpen { collapsed } = row.kind {
            ui.separator();
            let toggle_label = if collapsed { "Expand" } else { "Collapse" };
            if ui.button(toggle_label).clicked() {
                action = Some(JsonRowAction::Toggle(row.node_id));
                ui.close();
            }
            if !ctx.tree.foldable_descendants(row.node_id).is_empty() {
                if ui.button("Collapse children").clicked() {
                    action = Some(JsonRowAction::CollapseChildren(row.node_id));
                    ui.close();
                }
                if ui.button("Expand subtree").clicked() {
                    action = Some(JsonRowAction::ExpandSubtree(row.node_id));
                    ui.close();
                }
            }
        }

        if ctx.tree.has_foldable_nodes() {
            ui.separator();
            if ui.button("Expand all").clicked() {
                action = Some(JsonRowAction::ExpandAll);
                ui.close();
            }
            if ui.button("Collapse all").clicked() {
                action = Some(JsonRowAction::CollapseAll);
                ui.close();
            }
        }
    });

    action
}

fn append_key_prefix(
    job: &mut LayoutJob,
    node: &posterman_core::json_tree::JsonNode,
    font: &FontId,
    colors: &highlight::JsonColors,
) {
    if let Some(quoted) = node.quoted_key() {
        job.append(quoted, 0.0, TextFormat::simple(font.clone(), colors.key));
        job.append(": ", 0.0, TextFormat::simple(font.clone(), colors.plain));
    }
}
