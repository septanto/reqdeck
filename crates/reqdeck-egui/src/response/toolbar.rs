use super::{BodyRenderer, ResponseView, SplitDirection};
use crate::{
    icons,
    theme::{self, Palette},
};
use eframe::egui;
use reqdeck_core::response::ResponseTab;

impl ResponseView {
    pub(super) fn toggle_filter(&mut self) {
        match self.state.tab {
            ResponseTab::Body => {
                if self.body_filter_open {
                    self.body_filter_open = false;
                    if !self.body_filter_query.is_empty() {
                        self.body_filter_query.clear();
                        self.mark_body_filter_dirty();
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
                    if !self.headers_filter_query.is_empty() {
                        self.headers_filter_query.clear();
                        self.headers_rows_dirty = true;
                    }
                    self.focus_filter = false;
                } else {
                    self.headers_filter_open = true;
                    self.focus_filter = true;
                }
            }
            ResponseTab::Scripts => {}
        }
    }

    pub(super) fn show_header(&self, ui: &mut egui::Ui, split: &mut SplitDirection, p: &Palette) {
        ui.horizontal(|ui| {
            ui.set_min_height(24.0);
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

                let mid_rect = ui.available_rect_before_wrap();
                ui.allocate_ui_with_layout(
                    egui::vec2(mid_rect.width().max(1.0), mid_rect.height().max(24.0)),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if self.state.pending {
                            ui.spinner();
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new("Sending…").small().color(p.weak),
                                )
                                .truncate(),
                            )
                            .on_hover_text("Sending request… (30 s timeout)");
                        } else if let Some(response) = &self.state.response {
                            let color = theme::status_color(response.status, p);
                            theme::pill(
                                ui,
                                format!("{} {}", response.status, response.reason),
                                color,
                                p.pill_bg(color),
                            );
                            let elapsed_ms = response.elapsed.as_secs_f64() * 1000.0;
                            let size_text = theme::format_bytes(response.body.len());
                            let metrics_text = format!("{elapsed_ms:.0} ms · {size_text}");
                            let metrics_tip =
                                format!("{elapsed_ms:.1} ms · {} bytes", response.body.len());

                            if let Some(request_id) = &self.state.cached_as {
                                let item_gap = ui.spacing().item_spacing.x;
                                let full_cached = format!("Cached as @{request_id}");
                                let compact_cached = format!("@{request_id}");
                                let full_cached_w = theme::pill_size(ui, &full_cached).x;
                                let compact_cached_w = theme::pill_size(ui, &compact_cached).x;
                                let avail_after_status = ui.available_width();
                                let small_font = egui::TextStyle::Small.resolve(ui.style());
                                let metrics_w = ui
                                    .fonts_mut(|fonts| {
                                        fonts.layout_no_wrap(
                                            metrics_text.clone(),
                                            small_font,
                                            p.weak,
                                        )
                                    })
                                    .size()
                                    .x;

                                let (cached_display, cached_w) =
                                    if metrics_w + item_gap + full_cached_w <= avail_after_status {
                                        (full_cached.as_str(), full_cached_w)
                                    } else {
                                        (compact_cached.as_str(), compact_cached_w)
                                    };

                                let metrics_max_w =
                                    (avail_after_status - item_gap - cached_w).max(0.0);
                                if metrics_max_w >= 28.0 {
                                    let label_w = (metrics_w + 1.0).min(metrics_max_w);
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(label_w, ui.available_height()),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&metrics_text)
                                                        .small()
                                                        .color(p.weak),
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(&metrics_tip);
                                        },
                                    );
                                }

                                theme::pill_accessible(
                                    ui,
                                    cached_display,
                                    &full_cached,
                                    p.accent,
                                    p.pill_bg(p.accent),
                                )
                                .on_hover_text(&full_cached);
                            } else {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&metrics_text).small().color(p.weak),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(&metrics_tip);
                            }
                        }
                    },
                );
            });
        });
    }

    pub(super) fn show_sub_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        copied_recently: bool,
        has_formatted: bool,
        can_filter: bool,
    ) -> Option<String> {
        let mut copy_text = None;
        let header_count = self.state.response.as_ref().map_or(0, |r| r.headers.len());
        let renderer = self.active_body_renderer();
        let showing_json_tree = renderer == BodyRenderer::JsonTree && !self.state.raw;
        let showing_code = renderer == BodyRenderer::HighlightedCode && !self.state.raw;
        let wrap_supported = !matches!(renderer, BodyRenderer::Table | BodyRenderer::Image);

        let (has_foldables, can_collapse, can_expand) = if showing_json_tree {
            match &self.body_view {
                super::BodyViewState::Json(json) => (
                    json.tree.has_foldable_nodes(),
                    json.tree.can_collapse_all(&json.collapsed),
                    !json.collapsed.is_empty(),
                ),
                _ => (false, false, false),
            }
        } else if showing_code {
            (
                self.has_code_folds(),
                self.can_collapse_code(),
                self.can_expand_code(),
            )
        } else {
            (false, false, false)
        };

        let script_badge: Option<(String, egui::Color32)> =
            self.state.script_report.as_ref().and_then(|report| {
                let has_failures = report.has_failures();
                let passed = report.passed_count();
                let failed = report.failed_test_count();
                if has_failures {
                    let badge = if failed > 0 {
                        format!("{failed} failed")
                    } else if report.aborted.is_some() {
                        "Aborted".into()
                    } else {
                        "Error".into()
                    };
                    Some((badge, p.danger))
                } else if passed > 0 {
                    Some((format!("{passed} passed"), p.success))
                } else {
                    None
                }
            });

        // Estimate combined left-tabs + right-actions widths so narrow vertical splits wrap
        // cleanly onto two compact rows instead of colliding.
        let mut left_w =
            theme::segmented_toggle_size(ui, (icons::BRACES, "Body"), (icons::LIST, "Headers")).x;
        if self.state.script_report.is_some() {
            left_w += 6.0 + theme::labeled_icon_button_size(ui, icons::CODE, "Scripts").x;
            if let Some((badge, _)) = &script_badge {
                left_w += 6.0 + theme::pill_size(ui, badge).x;
            }
        }
        if self.state.tab == ResponseTab::Headers && header_count > 0 {
            left_w += 6.0 + theme::pill_size(ui, &header_count.to_string()).x;
        }
        if self.state.tab == ResponseTab::Body && self.state.response.is_some() {
            left_w += 6.0 + theme::pill_size(ui, self.state.format.label()).x;
        }

        let right_w = if self.state.tab == ResponseTab::Body && self.state.response.is_some() {
            let mut icons_count = 1usize; // Copy
            if has_formatted {
                icons_count += 1;
            }
            if wrap_supported {
                icons_count += 1;
            }
            if (showing_json_tree || showing_code) && has_foldables {
                icons_count += 2;
            }
            if can_filter {
                icons_count += 1;
            }
            icons_count as f32 * 24.0 + 11.0 // 22px icon + 2px spacing, plus hairline divider
        } else if self.state.tab == ResponseTab::Headers && header_count > 0 {
            2.0 * 24.0 + 11.0
        } else {
            24.0
        };

        let single_row = left_w + right_w + 12.0 <= ui.available_width();

        let has_response = self.state.response.is_some();
        let format_label = self.state.format.label();

        let render_tabs = |ui: &mut egui::Ui,
                           tab: &mut ResponseTab,
                           script_report_present: bool| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (body_resp, headers_resp) = theme::segmented_toggle(
                ui,
                (icons::BRACES, "Body", *tab == ResponseTab::Body),
                (icons::LIST, "Headers", *tab == ResponseTab::Headers),
                p,
            );
            if body_resp.on_hover_text("Response body").clicked() {
                *tab = ResponseTab::Body;
            }
            if headers_resp
                .on_hover_text(format!("Response headers ({header_count})"))
                .clicked()
            {
                *tab = ResponseTab::Headers;
            }

            if script_report_present {
                let scripts_resp = theme::labeled_icon_button(
                    ui,
                    icons::CODE,
                    "Scripts",
                    *tab == ResponseTab::Scripts,
                    true,
                    p,
                )
                .on_hover_text("Script hooks, assertions, warnings, and logs");
                if scripts_resp.clicked() {
                    *tab = ResponseTab::Scripts;
                }
                if let Some((badge, color)) = &script_badge {
                    theme::pill(ui, badge.as_str(), *color, p.pill_bg(*color));
                }
            }

            if *tab == ResponseTab::Headers && header_count > 0 {
                theme::pill(ui, header_count.to_string(), p.weak, p.subtle_pill_bg());
            }

            if *tab == ResponseTab::Body && has_response {
                let tooltip = format!("Detected response format: {format_label}");
                theme::pill(ui, format_label, p.weak, p.subtle_pill_bg()).on_hover_text(tooltip);
            }
        };

        let render_actions = |ui: &mut egui::Ui,
                              view: &mut Self,
                              copy_text: &mut Option<String>| {
            ui.spacing_mut().item_spacing.x = 2.0;

            let copy_tip = match view.state.tab {
                ResponseTab::Body => "Copy response body",
                ResponseTab::Headers => "Copy response headers",
                ResponseTab::Scripts => "Copy script report",
            };
            if copy_icon_button(
                ui,
                "Copy",
                copy_tip,
                copied_recently,
                view.state.can_copy(),
                p,
            ) {
                *copy_text = view.state.copy_text();
            }

            if view.state.tab == ResponseTab::Body && view.state.response.is_some() {
                theme::vertical_hairline(ui, 14.0, p);

                if has_formatted {
                    let raw_tip = if view.state.raw {
                        "Show formatted response"
                    } else {
                        "Show exact raw response text"
                    };
                    if theme::icon_button(ui, icons::CODE, "Raw body", view.state.raw, true, p)
                        .on_hover_text(raw_tip)
                        .clicked()
                    {
                        view.state.raw = !view.state.raw;
                    }
                }

                if wrap_supported {
                    let wrap_tip = if view.word_wrap {
                        "Disable word wrap"
                    } else {
                        "Wrap long lines to fit panel width"
                    };
                    if theme::icon_button(
                        ui,
                        icons::TEXT_WRAP,
                        "Word wrap",
                        view.word_wrap,
                        true,
                        p,
                    )
                    .on_hover_text(wrap_tip)
                    .clicked()
                    {
                        view.word_wrap = !view.word_wrap;
                        view.body_view.invalidate_wrapped_heights();
                        view.raw_view.wrapped_heights = None;
                    }
                }

                if (showing_json_tree || showing_code) && has_foldables {
                    let (collapse_label, collapse_tip, expand_label, expand_tip) = if showing_code {
                        (
                            "Collapse markup",
                            "Collapse nested elements",
                            "Expand markup",
                            "Expand all elements",
                        )
                    } else {
                        (
                            "Collapse JSON",
                            "Collapse JSON nodes",
                            "Expand JSON",
                            "Expand all JSON nodes",
                        )
                    };
                    if theme::icon_button(
                        ui,
                        icons::CHEVRONS_DOWN_UP,
                        collapse_label,
                        false,
                        can_collapse,
                        p,
                    )
                    .on_hover_text(collapse_tip)
                    .clicked()
                    {
                        match &mut view.body_view {
                            super::BodyViewState::Code(code) if showing_code => {
                                for &open in &code.collapse_targets {
                                    code.collapsed.insert(open);
                                }
                                code.rows_dirty = true;
                            }
                            super::BodyViewState::Json(json) if !showing_code => {
                                for id in json.tree.collapse_all_targets() {
                                    json.collapsed.insert(id);
                                }
                                json.rows_dirty = true;
                            }
                            _ => {}
                        }
                    }

                    if theme::icon_button(
                        ui,
                        icons::CHEVRONS_UP_DOWN,
                        expand_label,
                        false,
                        can_expand,
                        p,
                    )
                    .on_hover_text(expand_tip)
                    .clicked()
                    {
                        match &mut view.body_view {
                            super::BodyViewState::Code(code) if showing_code => {
                                code.collapsed.clear();
                                code.rows_dirty = true;
                            }
                            super::BodyViewState::Json(json) if !showing_code => {
                                json.collapsed.clear();
                                json.rows_dirty = true;
                            }
                            _ => {}
                        }
                    }
                }

                if can_filter {
                    let filter_active =
                        view.body_filter_open || !view.body_filter_query.trim().is_empty();
                    if theme::icon_button(
                        ui,
                        icons::SEARCH,
                        "Filter response",
                        filter_active,
                        can_filter,
                        p,
                    )
                    .on_hover_text(match renderer {
                        BodyRenderer::HighlightedCode => "Filter response lines",
                        BodyRenderer::Table => "Filter response rows",
                        BodyRenderer::Sse => "Filter response events",
                        _ => "Filter JSON keys and values",
                    })
                    .clicked()
                    {
                        view.toggle_filter();
                    }
                }
            } else if view.state.tab == ResponseTab::Headers && header_count > 0 {
                theme::vertical_hairline(ui, 14.0, p);
                let filter_active =
                    view.headers_filter_open || !view.headers_filter_query.trim().is_empty();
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
                    view.toggle_filter();
                }
            }
        };

        let script_report_present = self.state.script_report.is_some();
        if single_row {
            ui.horizontal(|ui| {
                ui.set_min_height(26.0);
                render_tabs(ui, &mut self.state.tab, script_report_present);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_actions(ui, self, &mut copy_text);
                });
            });
        } else {
            ui.horizontal(|ui| {
                ui.set_min_height(26.0);
                let row_rect = ui.available_rect_before_wrap();
                ui.allocate_ui_with_layout(
                    egui::vec2(row_rect.width().max(1.0), row_rect.height().max(26.0)),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                        render_tabs(ui, &mut self.state.tab, script_report_present);
                    },
                );
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.set_min_height(24.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_actions(ui, self, &mut copy_text);
                });
            });
        }

        copy_text
    }

    pub(super) fn show_filter_bar(&mut self, ui: &mut egui::Ui, p: &Palette, kind: FilterTarget) {
        let input_id = self.scoped_id(("response_filter_input", kind.is_body()));
        let body = kind.is_body();
        let has_query = if body {
            !self.body_filter_query.trim().is_empty()
        } else {
            !self.headers_filter_query.trim().is_empty()
        };

        let match_count = if !has_query {
            None
        } else {
            let count = match kind {
                FilterTarget::JsonTree => {
                    self.ensure_visible_rows();
                    match &self.body_view {
                        super::BodyViewState::Json(json) => {
                            json.visible_rows.iter().filter(|row| row.matched).count()
                        }
                        _ => 0,
                    }
                }
                FilterTarget::Code => {
                    self.ensure_code_rows();
                    match &self.body_view {
                        super::BodyViewState::Code(code) => code.rows.len(),
                        _ => 0,
                    }
                }
                FilterTarget::Table => {
                    self.ensure_table_rows();
                    match &self.body_view {
                        super::BodyViewState::Table(table) => table.visible_rows.len(),
                        _ => 0,
                    }
                }
                FilterTarget::Events => {
                    self.ensure_events_rows();
                    match &self.body_view {
                        super::BodyViewState::Sse(sse) => sse.visible.len(),
                        _ => 0,
                    }
                }
                FilterTarget::Headers => {
                    self.ensure_headers_rows();
                    self.headers_visible.len()
                }
            };
            Some(count)
        };

        let badge_label = match_count.map(|count| {
            if count == 1 {
                "1 match".to_owned()
            } else {
                format!("{count} matches")
            }
        });
        let badge_tuple = match_count
            .zip(badge_label.as_deref())
            .map(|(count, label)| {
                let (fg, bg) = if count > 0 {
                    (p.accent, p.tint(p.accent, if p.dark { 36 } else { 22 }))
                } else {
                    (p.weak, p.tint(p.text, if p.dark { 18 } else { 10 }))
                };
                (label, fg, bg)
            });

        let hint = match kind {
            FilterTarget::JsonTree => "Filter JSON keys or values…",
            FilterTarget::Code => "Filter lines…",
            FilterTarget::Table => "Filter rows…",
            FilterTarget::Events => "Filter events…",
            FilterTarget::Headers => "Filter headers…",
        };
        let request_focus = std::mem::take(&mut self.focus_filter);
        let query = if body {
            &mut self.body_filter_query
        } else {
            &mut self.headers_filter_query
        };
        let res = theme::inline_filter_bar(
            ui,
            query,
            theme::FilterBarConfig {
                id: input_id,
                hint,
                badge: badge_tuple,
                clear_label: "Close filter",
                request_focus,
                dismissible: true,
                width: None,
            },
            p,
        );
        if res.changed {
            if body {
                self.mark_body_filter_dirty();
            } else {
                self.headers_rows_dirty = true;
            }
        }
        if res.dismissed {
            if body {
                self.body_filter_open = false;
                self.mark_body_filter_dirty();
            } else {
                self.headers_filter_open = false;
                self.headers_rows_dirty = true;
            }
        }
    }
}

pub(super) fn copy_icon_button(
    ui: &mut egui::Ui,
    accessible_label: &str,
    tooltip: &str,
    copied_recently: bool,
    enabled: bool,
    p: &Palette,
) -> bool {
    let icon = if copied_recently {
        icons::CHECK
    } else {
        icons::COPY
    };
    let tip = if copied_recently { "Copied!" } else { tooltip };
    theme::icon_button(ui, icon, accessible_label, copied_recently, enabled, p)
        .on_hover_text(tip)
        .clicked()
}

/// Which response view the inline filter bar currently targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FilterTarget {
    JsonTree,
    Code,
    Table,
    Events,
    Headers,
}

impl FilterTarget {
    fn is_body(self) -> bool {
        !matches!(self, FilterTarget::Headers)
    }
}
