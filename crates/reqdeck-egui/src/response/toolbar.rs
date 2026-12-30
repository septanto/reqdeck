use super::{BodyRenderer, ResponseView, SplitDirection};
use crate::{
    icons,
    theme::{self, Palette, Tip as _},
};
use eframe::egui;
use reqdeck_core::{http::HttpResponse, response::ResponseTab};

const HEADER_HEIGHT: f32 = 32.0;
const TAB_GAP: f32 = 16.0;

/// Display text for the status line of a finished response.
struct ResponseSummary {
    code: u16,
    status: String,
    metrics: String,
    exact_metrics: String,
}

impl ResponseSummary {
    fn new(response: &HttpResponse) -> Self {
        let elapsed_ms = response.elapsed.as_secs_f64() * 1000.0;
        let bytes = response.body.len();
        Self {
            code: response.status,
            status: format!("{} {}", response.status, response.reason)
                .trim_end()
                .to_owned(),
            metrics: format!("{elapsed_ms:.0} ms · {}", theme::format_bytes(bytes)),
            exact_metrics: format!("{elapsed_ms:.1} ms · {bytes} bytes"),
        }
    }
}

fn show_move_item(ui: &mut egui::Ui, split: &mut SplitDirection, p: &Palette) {
    let (label, next) = match *split {
        SplitDirection::Vertical => ("Move to bottom", SplitDirection::Horizontal),
        SplitDirection::Horizontal => ("Move to right", SplitDirection::Vertical),
    };
    if theme::dropdown_item(ui, label, None, true, p).clicked() {
        *split = next;
        ui.ctx().request_repaint();
        ui.close();
    }
}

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

    /// Panel title and `⋯` menu, shown while there is no response to describe.
    pub(super) fn show_title_row(
        &self,
        ui: &mut egui::Ui,
        split: &mut SplitDirection,
        p: &Palette,
    ) {
        ui.horizontal(|ui| {
            ui.set_min_height(HEADER_HEIGHT);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                theme::more_menu(
                    ui,
                    self.scoped_id("response_menu"),
                    "Response options",
                    false,
                    p,
                    |ui| show_move_item(ui, split, p),
                );
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new("Response").size(15.0).color(p.text))
                            .truncate(),
                    );
                });
            });
        });
    }

    /// Outcome of the script checks shown next to the Scripts tab.
    fn script_summary(&self, p: &Palette) -> Option<(String, egui::Color32)> {
        let report = self.state.script_report.as_ref()?;
        let passed = report.passed_count();
        let failed = report.failed_test_count();
        if report.has_failures() {
            let text = if failed > 0 {
                format!("{failed} failed")
            } else if report.aborted.is_some() {
                "Aborted".into()
            } else {
                "Error".into()
            };
            Some((text, p.danger))
        } else if passed > 0 {
            Some((format!("{passed} passed"), p.success))
        } else {
            None
        }
    }

    /// Header of a finished request: tabs on the left; status, metrics, and actions on the right.
    /// Returns text to copy to the clipboard.
    pub(super) fn show_tab_row(
        &mut self,
        ui: &mut egui::Ui,
        split: &mut SplitDirection,
        p: &Palette,
        copied_recently: bool,
        can_filter: bool,
    ) -> Option<String> {
        let body_font = egui::FontId::proportional(13.0);
        let small_font = egui::FontId::proportional(11.0);
        let summary = self.script_summary(p);
        let status = self.state.response.as_ref().map(ResponseSummary::new);

        let mut tabs_w = theme::text_size(ui, "Body", &body_font).x
            + TAB_GAP
            + theme::text_size(ui, "Headers", &body_font).x;
        if self.state.script_report.is_some() {
            tabs_w += TAB_GAP + theme::text_size(ui, "Scripts", &body_font).x;
            if let Some((text, _)) = &summary {
                tabs_w += 6.0 + theme::text_size(ui, text, &small_font).x;
            }
        }
        let actions = 2.0 + f32::from(can_filter) + f32::from(self.can_wrap());
        let actions_w = actions * theme::CONTROL_HEIGHT + (actions - 1.0) * 4.0;
        let (status_w, metrics_w) = status.as_ref().map_or((0.0, 0.0), |s| {
            (
                12.0 + theme::text_size(ui, &s.status, &body_font).x,
                12.0 + theme::text_size(ui, &s.metrics, &small_font).x,
            )
        });

        let room = ui.available_width() - tabs_w - actions_w - 16.0;
        let mut copy_text = None;
        if room >= status_w {
            // Metrics are repeated in the status tooltip, so they give way first.
            let show_metrics = room >= status_w + metrics_w;
            ui.horizontal(|ui| {
                ui.set_min_height(HEADER_HEIGHT);
                self.show_tabs(ui, summary.as_ref(), p);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    copy_text = self.show_actions(ui, split, p, copied_recently, can_filter);
                    ui.add_space(8.0);
                    if let Some(status) = &status {
                        self.show_status(ui, status, show_metrics, p);
                    }
                });
            });
        } else {
            ui.horizontal(|ui| {
                ui.set_min_height(HEADER_HEIGHT);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    copy_text = self.show_actions(ui, split, p, copied_recently, can_filter);
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        if let Some(status) = &status {
                            let show_metrics = ui.available_width() >= status_w + metrics_w;
                            self.show_status(ui, status, show_metrics, p);
                        }
                    });
                });
            });
            ui.horizontal(|ui| {
                ui.set_min_height(HEADER_HEIGHT);
                self.show_tabs(ui, summary.as_ref(), p);
            });
        }
        copy_text
    }

    fn show_tabs(
        &mut self,
        ui: &mut egui::Ui,
        script_summary: Option<&(String, egui::Color32)>,
        p: &Palette,
    ) {
        ui.spacing_mut().item_spacing.x = TAB_GAP;
        let header_count = self.state.response.as_ref().map_or(0, |r| r.headers.len());
        let tab = &mut self.state.tab;
        let body = theme::tab(ui, "Body", *tab == ResponseTab::Body, p);
        if body.clicked() {
            *tab = ResponseTab::Body;
        }
        let headers = theme::tab(ui, "Headers", *tab == ResponseTab::Headers, p)
            .tip(format!("{header_count} response headers"), None);
        if headers.clicked() {
            *tab = ResponseTab::Headers;
        }
        if self.state.script_report.is_some() {
            let scripts = theme::tab(ui, "Scripts", *tab == ResponseTab::Scripts, p)
                .tip("Hooks, checks, warnings, and logs", None);
            if scripts.clicked() {
                *tab = ResponseTab::Scripts;
            }
            if let Some((text, color)) = script_summary {
                ui.add_space(6.0 - TAB_GAP);
                ui.label(egui::RichText::new(text).small().color(*color));
            }
        }
    }

    /// Status and metrics, ordered so the status reads first in either layout direction.
    fn show_status(
        &self,
        ui: &mut egui::Ui,
        summary: &ResponseSummary,
        show_metrics: bool,
        p: &Palette,
    ) {
        ui.spacing_mut().item_spacing.x = 12.0;
        let metrics = |ui: &mut egui::Ui| {
            if show_metrics {
                ui.label(egui::RichText::new(&summary.metrics).small().color(p.weak))
                    .tip(&summary.exact_metrics, None);
            }
        };
        let rtl = ui.layout().prefer_right_to_left();
        if rtl {
            metrics(ui);
        }
        let color = theme::status_color(summary.code, p);
        ui.add(egui::Label::new(egui::RichText::new(&summary.status).color(color)).truncate())
            .on_hover_ui(|ui| {
                let line = |ui: &mut egui::Ui, text: &str, color| {
                    ui.label(egui::RichText::new(text).small().color(color));
                };
                line(ui, &summary.exact_metrics, p.text);
                line(
                    ui,
                    &format!("Format: {}", self.state.format.label()),
                    p.weak,
                );
                if !self.state.origin.is_empty() {
                    line(ui, &self.state.origin, p.weak);
                }
                if let Some(id) = &self.state.cached_as {
                    line(ui, &format!("Cached as @{id}"), p.weak);
                }
            });
        if !rtl {
            metrics(ui);
        }
    }

    /// Whether the body on screen has lines that can wrap.
    fn can_wrap(&self) -> bool {
        self.state.tab == ResponseTab::Body
            && self.state.response.is_some()
            && !matches!(
                self.active_body_renderer(),
                BodyRenderer::Table | BodyRenderer::Image
            )
    }

    /// `⋯`, copy, wrap, and search, laid out right to left.
    fn show_actions(
        &mut self,
        ui: &mut egui::Ui,
        split: &mut SplitDirection,
        p: &Palette,
        copied_recently: bool,
        can_filter: bool,
    ) -> Option<String> {
        ui.spacing_mut().item_spacing.x = 4.0;
        self.show_response_menu(ui, split, p);

        let mut copy_text = None;
        let (icon, tip) = if copied_recently {
            (icons::CHECK, "Copied")
        } else {
            let tip = match self.state.tab {
                ResponseTab::Body => "Copy body",
                ResponseTab::Headers => "Copy headers",
                ResponseTab::Scripts => "Copy script report",
            };
            (icons::COPY, tip)
        };
        let can_copy = self.state.can_copy();
        if theme::toolbar_icon_button(ui, icon, "Copy", copied_recently, can_copy, p)
            .tip(tip, None)
            .clicked()
        {
            copy_text = self.state.copy_text();
        }

        if self.can_wrap()
            && theme::toolbar_icon_button(
                ui,
                icons::TEXT_WRAP,
                "Wrap response",
                self.word_wrap,
                true,
                p,
            )
            .tip("Wrap lines", None)
            .clicked()
        {
            self.word_wrap = !self.word_wrap;
            self.body_view.invalidate_wrapped_heights();
            self.raw_view.wrapped_heights = None;
        }

        if can_filter {
            let (open, query) = if self.state.tab == ResponseTab::Body {
                (self.body_filter_open, &self.body_filter_query)
            } else {
                (self.headers_filter_open, &self.headers_filter_query)
            };
            let active = open || !query.trim().is_empty();
            let tip = match (self.state.tab, self.active_body_renderer()) {
                (ResponseTab::Headers, _) => "Filter headers",
                (_, BodyRenderer::HighlightedCode) => "Filter lines",
                (_, BodyRenderer::Table) => "Filter rows",
                (_, BodyRenderer::Sse) => "Filter events",
                _ => "Filter keys and values",
            };
            if theme::toolbar_icon_button(ui, icons::SEARCH, "Filter response", active, true, p)
                .tip(tip, None)
                .clicked()
            {
                self.toggle_filter();
            }
        }
        copy_text
    }

    fn show_response_menu(&mut self, ui: &mut egui::Ui, split: &mut SplitDirection, p: &Palette) {
        let on_body = self.state.tab == ResponseTab::Body && self.state.response.is_some();
        let (can_collapse, can_expand) = match (self.active_body_renderer(), &self.body_view) {
            _ if !on_body => (false, false),
            (BodyRenderer::JsonTree, super::BodyViewState::Json(json)) => (
                json.tree.can_collapse_all(&json.collapsed),
                !json.collapsed.is_empty(),
            ),
            (BodyRenderer::HighlightedCode, _) => {
                (self.can_collapse_code(), self.can_expand_code())
            }
            _ => (false, false),
        };
        let popup_id = self.scoped_id("response_menu");
        let changed_view = on_body && self.state.raw;
        theme::more_menu(ui, popup_id, "Response options", changed_view, p, |ui| {
            if on_body {
                if theme::dropdown_item(ui, "Expand all", None, can_expand, p).clicked() {
                    self.expand_all_body_folds();
                    ui.close();
                }
                if theme::dropdown_item(ui, "Collapse all", None, can_collapse, p).clicked() {
                    self.collapse_all_body_folds();
                    ui.close();
                }
                if self.has_formatted_view()
                    && theme::dropdown_check_item(ui, "View raw", self.state.raw, p)
                        .tip("Show the body exactly as received", None)
                        .clicked()
                {
                    self.state.raw = !self.state.raw;
                    ui.close();
                }
                theme::dropdown_divider(ui, p);
            }
            show_move_item(ui, split, p);
        });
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
    let tip = if copied_recently { "Copied" } else { tooltip };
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
