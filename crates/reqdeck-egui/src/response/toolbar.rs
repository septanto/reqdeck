use super::{BodyRenderer, ResponseView, SplitDirection};
use crate::{
    icons,
    theme::{self, Palette},
};
use eframe::egui;
use reqdeck_core::response::ResponseTab;

impl ResponseView {
    pub(super) fn toggle_filter(&mut self) {
        let is_body = match self.state.tab {
            ResponseTab::Body => true,
            ResponseTab::Headers => false,
            ResponseTab::Scripts => return,
        };
        let (open, query) = if is_body {
            (&mut self.body_filter_open, &mut self.body_filter_query)
        } else {
            (
                &mut self.headers_filter_open,
                &mut self.headers_filter_query,
            )
        };
        if *open {
            *open = false;
            let had_query = !query.is_empty();
            query.clear();
            if had_query {
                if is_body {
                    self.mark_body_filter_dirty();
                } else {
                    self.headers_rows_dirty = true;
                }
            }
            self.focus_filter = false;
        } else {
            *open = true;
            self.focus_filter = true;
        }
    }

    fn collapse_all_body_folds(&mut self) {
        match &mut self.body_view {
            super::BodyViewState::Code(code) => {
                for &open in &code.collapse_targets {
                    code.collapsed.insert(open);
                }
                code.rows_dirty = true;
            }
            super::BodyViewState::Json(json) => {
                for id in json.tree.collapse_all_targets() {
                    json.collapsed.insert(id);
                }
                json.rows_dirty = true;
            }
            _ => {}
        }
    }

    fn expand_all_body_folds(&mut self) {
        match &mut self.body_view {
            super::BodyViewState::Code(code) => {
                code.collapsed.clear();
                code.rows_dirty = true;
            }
            super::BodyViewState::Json(json) => {
                json.collapsed.clear();
                json.rows_dirty = true;
            }
            _ => {}
        }
    }

    pub(super) fn show_empty_header(
        &self,
        ui: &mut egui::Ui,
        split: &mut SplitDirection,
        p: &Palette,
    ) {
        ui.horizontal(|ui| {
            ui.set_min_height(26.0);
            ui.spacing_mut().item_spacing.x = 6.0;
            theme::section(ui, "Response");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                show_split_buttons(ui, split, p);
                if self.state.pending {
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(egui::RichText::new("Sending…").small().color(p.weak))
                            .truncate(),
                    )
                    .on_hover_text(format!(
                        "Sending request… ({} s timeout)",
                        reqdeck_core::http::REQUEST_TIMEOUT.as_secs()
                    ));
                    ui.spinner();
                }
            });
        });
    }

    pub(super) fn show_origin_strip(&self, ui: &mut egui::Ui, p: &Palette) {
        if self.state.origin.is_empty() && self.state.cached_as.is_none() {
            return;
        }
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.set_min_height(18.0);
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if let Some(request_id) = &self.state.cached_as {
                    let full_cached = format!("Cached as @{request_id}");
                    let compact_cached = format!("@{request_id}");
                    let full_w = theme::pill_size(ui, &full_cached).x;
                    let avail = ui.available_width();
                    let display = if full_w + 120.0 <= avail {
                        full_cached.as_str()
                    } else {
                        compact_cached.as_str()
                    };
                    theme::pill_accessible(
                        ui,
                        display,
                        &full_cached,
                        p.accent,
                        p.pill_bg(p.accent),
                    )
                    .on_hover_text(&full_cached);
                }

                if !self.state.origin.is_empty() {
                    let left_rect = ui.available_rect_before_wrap();
                    ui.allocate_ui_with_layout(
                        egui::vec2(left_rect.width().max(1.0), 18.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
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
                        },
                    );
                }
            });
        });
    }

    pub(super) fn show_unified_header(
        &mut self,
        ui: &mut egui::Ui,
        split: &mut SplitDirection,
        p: &Palette,
        copied_recently: bool,
        has_formatted: bool,
        can_filter: bool,
    ) -> Option<String> {
        let mut copy_text = None;
        let header_count = self.state.response.as_ref().map_or(0, |r| r.headers.len());
        let renderer = self.active_body_renderer();
        let showing_json_tree = renderer == BodyRenderer::JsonTree;
        let showing_code = renderer == BodyRenderer::HighlightedCode;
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

        let has_more_menu = self.state.tab == ResponseTab::Body
            && self.state.response.is_some()
            && (has_formatted
                || wrap_supported
                || ((showing_json_tree || showing_code) && has_foldables));

        let status_info = self.state.response.as_ref().map(|r| {
            let color = theme::status_color(r.status, p);
            let status_label = format!("{} {}", r.status, r.reason);
            let elapsed_ms = r.elapsed.as_secs_f64() * 1000.0;
            let size_text = theme::format_bytes(r.body.len());
            let metrics_text = format!("{elapsed_ms:.0} ms · {size_text}");
            let metrics_tip = format!("{elapsed_ms:.1} ms · {} bytes", r.body.len());
            (status_label, color, metrics_text, metrics_tip)
        });

        // Estimate combined left-tabs + right-status/actions widths so narrow splits wrap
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

        let mut right_w = 2.0 * 24.0 + 24.0; // Split (2) + Copy (1)
        if has_more_menu {
            right_w += 24.0;
        }
        if (self.state.tab == ResponseTab::Body && self.state.response.is_some() && can_filter)
            || (self.state.tab == ResponseTab::Headers && header_count > 0)
        {
            right_w += 24.0;
        }
        if let Some((status_label, _, metrics_text, _)) = &status_info {
            let small_font = egui::TextStyle::Small.resolve(ui.style());
            let metrics_w = ui
                .fonts_mut(|fonts| fonts.layout_no_wrap(metrics_text.clone(), small_font, p.weak))
                .size()
                .x;
            right_w += theme::pill_size(ui, status_label).x + metrics_w + 18.0;
        }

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

        let mut render_right_controls =
            |ui: &mut egui::Ui, view: &mut Self, copy_text: &mut Option<String>| {
                ui.spacing_mut().item_spacing.x = 2.0;

                // Rightmost: More menu (`⋯`) -> Split toggle -> Copy -> Search -> Metrics -> Status
                // (laid out right-to-left).
                if has_more_menu {
                    let more_popup_id = view.scoped_id("response_more_popup");
                    let more_open = egui::Popup::is_id_open(ui.ctx(), more_popup_id);
                    let more_btn = theme::icon_button(
                        ui,
                        icons::ELLIPSIS,
                        "Response actions",
                        more_open,
                        true,
                        p,
                    )
                    .on_hover_text("More response view options (Fold, Wrap, Raw)");
                    egui::Popup::menu(&more_btn)
                        .id(more_popup_id)
                        .align(egui::RectAlign::BOTTOM_END)
                        .gap(6.0)
                        .width(204.0)
                        .frame(theme::dropdown_frame(p))
                        .show(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(6.0, 2.0);
                            if (showing_json_tree || showing_code) && has_foldables {
                                let (collapse_label, collapse_tip, expand_label, expand_tip) =
                                    if showing_code {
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
                                if theme::dropdown_item(
                                    ui,
                                    icons::CHEVRONS_DOWN_UP,
                                    collapse_label,
                                    None,
                                    can_collapse,
                                    None,
                                    p,
                                )
                                .on_hover_text(collapse_tip)
                                .clicked()
                                {
                                    view.collapse_all_body_folds();
                                    ui.close();
                                }
                                if theme::dropdown_item(
                                    ui,
                                    icons::CHEVRONS_UP_DOWN,
                                    expand_label,
                                    None,
                                    can_expand,
                                    None,
                                    p,
                                )
                                .on_hover_text(expand_tip)
                                .clicked()
                                {
                                    view.expand_all_body_folds();
                                    ui.close();
                                }
                                if wrap_supported || has_formatted {
                                    theme::dropdown_divider(ui, p);
                                }
                            }
                            if wrap_supported {
                                let wrap_icon = if view.word_wrap {
                                    icons::CHECK
                                } else {
                                    icons::TEXT_WRAP
                                };
                                let wrap_tip = if view.word_wrap {
                                    "Disable word wrap"
                                } else {
                                    "Wrap long lines to fit panel width"
                                };
                                if theme::dropdown_item(
                                    ui,
                                    wrap_icon,
                                    "Word wrap",
                                    None,
                                    true,
                                    view.word_wrap.then_some(p.accent),
                                    p,
                                )
                                .on_hover_text(wrap_tip)
                                .clicked()
                                {
                                    view.word_wrap = !view.word_wrap;
                                    view.body_view.invalidate_wrapped_heights();
                                    view.raw_view.wrapped_heights = None;
                                    ui.close();
                                }
                            }
                            if has_formatted {
                                let raw_icon = if view.state.raw {
                                    icons::CHECK
                                } else {
                                    icons::CODE
                                };
                                let raw_tip = if view.state.raw {
                                    "Show formatted response"
                                } else {
                                    "Show exact raw response text"
                                };
                                if theme::dropdown_item(
                                    ui,
                                    raw_icon,
                                    "Raw body",
                                    None,
                                    true,
                                    view.state.raw.then_some(p.accent),
                                    p,
                                )
                                .on_hover_text(raw_tip)
                                .clicked()
                                {
                                    view.state.raw = !view.state.raw;
                                    ui.close();
                                }
                            }
                        });
                }

                show_split_buttons(ui, split, p);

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

                if view.state.tab == ResponseTab::Body
                    && view.state.response.is_some()
                    && can_filter
                {
                    let filter_active =
                        view.body_filter_open || !view.body_filter_query.trim().is_empty();
                    if theme::icon_button(
                        ui,
                        icons::SEARCH,
                        "Filter response",
                        filter_active,
                        true,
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
                } else if view.state.tab == ResponseTab::Headers && header_count > 0 {
                    let filter_active =
                        view.headers_filter_open || !view.headers_filter_query.trim().is_empty();
                    if theme::icon_button(
                        ui,
                        icons::SEARCH,
                        "Filter response",
                        filter_active,
                        true,
                        p,
                    )
                    .on_hover_text("Filter response headers")
                    .clicked()
                    {
                        view.toggle_filter();
                    }
                }

                if let Some((status_label, color, metrics_text, metrics_tip)) = &status_info {
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(metrics_text.as_str())
                                .small()
                                .color(p.weak),
                        )
                        .truncate(),
                    )
                    .on_hover_text(metrics_tip.as_str());
                    ui.add_space(4.0);
                    theme::pill(ui, status_label.as_str(), *color, p.pill_bg(*color));
                }
            };

        let script_report_present = self.state.script_report.is_some();
        if single_row {
            ui.horizontal(|ui| {
                ui.set_min_height(26.0);
                render_tabs(ui, &mut self.state.tab, script_report_present);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_right_controls(ui, self, &mut copy_text);
                });
            });
        } else {
            ui.horizontal(|ui| {
                ui.set_min_height(26.0);
                let row_rect = ui.available_rect_before_wrap();
                ui.allocate_ui_with_layout(
                    egui::vec2(row_rect.width().max(1.0), 26.0),
                    egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                    |ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                        render_tabs(ui, &mut self.state.tab, script_report_present);
                    },
                );
            });
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.set_min_height(24.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_right_controls(ui, self, &mut copy_text);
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

fn show_split_buttons(ui: &mut egui::Ui, split: &mut SplitDirection, p: &Palette) {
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
