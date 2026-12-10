mod code_view;
mod headers;
mod image_view;
mod json_view;
mod raw;
mod scripts;
mod sse_view;
mod table_view;
mod virtual_list;

mod selection;
mod toolbar;
use crate::{
    icons,
    theme::{self, Palette},
};
use eframe::egui::{self, Margin, Stroke, Vec2};
use posterman_core::{
    csv_table::CsvTable,
    http::HttpResponse,
    json_tree::{JsonRow, JsonTree, contains_ascii_case_insensitive},
    markup::MarkupDocument,
    response::{PreparedBody, ResponseState, ResponseTab},
    response_format::ResponseFormat,
    script::{HookReport, ScriptLocation},
    sse::SseStream,
};
use std::{
    collections::{HashMap, HashSet},
    ops::{Deref, DerefMut, Range},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use virtual_list::WrappedHeightCache;

const COPY_FEEDBACK_SECS: f64 = 1.5;

fn next_response_view_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SplitDirection {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResponseAction {
    Cancel,
    JumpToScript(ScriptLocation),
}

/// Strategy enum selecting how the response body is rendered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyRenderer {
    /// Foldable tree for JSON and YAML values.
    JsonTree,
    /// Syntax-highlighted, foldable code (XML/HTML).
    HighlightedCode,
    /// Inline image preview.
    Image,
    /// Delimited table (CSV/TSV).
    Table,
    /// Server-Sent Events list.
    Sse,
    /// Hex dump of a binary body.
    Hex,
    /// Unformatted text.
    Plain,
}

pub struct ResponseView {
    /// Instance-scoped ID salt so multiple response panels (e.g. response history/diff)
    /// never collide on scroll areas or filter inputs.
    pub(super) instance_id: egui::Id,
    pub(super) state: ResponseState,
    pub(super) json_tree: Option<Arc<JsonTree>>,
    pub(super) collapsed: HashSet<usize>,
    pub(super) visible_rows: Vec<JsonRow>,
    pub(super) max_row_chars: usize,
    pub(super) rows_dirty: bool,
    pub(super) json_selection: selection::JsonSelection,
    pub(super) wrapped_heights: Option<WrappedHeightCache>,
    pub(super) raw_lines: Vec<Range<usize>>,
    pub(super) max_raw_line_chars: usize,
    pub(super) raw_wrapped_heights: Option<WrappedHeightCache>,
    /// Pretty-printed XML/HTML with fold regions.
    pub(super) markup: Option<Arc<MarkupDocument>>,
    /// Text shown by the code view: pretty markup, or the raw body for unparseable
    /// markup/YAML so it still gets syntax highlighting.
    pub(super) code_text: Option<Arc<str>>,
    /// CSV/TSV table.
    pub(super) table: Option<Arc<CsvTable>>,
    /// Precomputed max visible char count per table column.
    pub(super) table_col_max_chars: Vec<usize>,
    /// Precomputed column header labels.
    pub(super) table_labels: Vec<String>,
    /// Filtered row indices into `table.rows`.
    pub(super) table_visible_rows: Vec<usize>,
    pub(super) table_rows_dirty: bool,
    /// Parsed Server-Sent Events.
    pub(super) events: Option<Arc<SseStream>>,
    /// Filtered event indices into `events.events`.
    pub(super) events_visible: Vec<usize>,
    pub(super) events_rows_dirty: bool,
    /// Measured heights of the visible event blocks.
    pub(super) events_heights: Option<WrappedHeightCache>,
    /// Widest measured event content width, used for horizontal scrolling when unwrapped.
    pub(super) events_content_width: f32,
    /// Decoded image preview for the current response.
    pub(super) image: Option<image_view::ImageState>,
    /// Scale the image preview to the panel width instead of showing native pixels.
    pub image_fit: bool,
    /// Line ranges of the prepared code document.
    pub(super) code_lines: Vec<Range<usize>>,
    pub(super) code_max_line_chars: usize,
    /// Precomputed markup fold map (`open_line -> close_line`).
    pub(super) code_folds: HashMap<usize, usize>,
    /// Precomputed collapse-all target lines for the current markup document.
    pub(super) code_collapse_targets: Vec<usize>,
    /// Visible rows after folding.
    pub(super) code_rows: Vec<posterman_core::markup::CodeRow>,
    pub(super) code_rows_dirty: bool,
    /// Opening lines of collapsed folds.
    pub(super) code_collapsed: HashSet<usize>,
    /// Cached syntax spans for the prepared code document.
    pub(super) code_spans: Option<Arc<Vec<posterman_core::highlight::Span>>>,
    pub(super) code_wrapped_heights: Option<WrappedHeightCache>,
    pub word_wrap: bool,
    pub body_filter_open: bool,
    pub body_filter_query: String,
    pub headers_filter_open: bool,
    pub headers_filter_query: String,
    pub(super) focus_filter: bool,
    pub(super) copied_until: Option<f64>,
}

impl Default for ResponseView {
    fn default() -> Self {
        Self {
            instance_id: egui::Id::new(("response_view", next_response_view_id())),
            state: ResponseState::default(),
            json_tree: None,
            collapsed: HashSet::new(),
            visible_rows: Vec::new(),
            max_row_chars: 0,
            rows_dirty: false,
            json_selection: selection::JsonSelection::default(),
            wrapped_heights: None,
            raw_lines: Vec::new(),
            max_raw_line_chars: 0,
            raw_wrapped_heights: None,
            markup: None,
            code_text: None,
            table: None,
            table_col_max_chars: Vec::new(),
            table_labels: Vec::new(),
            table_visible_rows: Vec::new(),
            table_rows_dirty: false,
            events: None,
            events_visible: Vec::new(),
            events_rows_dirty: false,
            events_heights: None,
            events_content_width: 0.0,
            image: None,
            image_fit: true,
            code_lines: Vec::new(),
            code_max_line_chars: 0,
            code_folds: HashMap::new(),
            code_collapse_targets: Vec::new(),
            code_rows: Vec::new(),
            code_rows_dirty: false,
            code_collapsed: HashSet::new(),
            code_spans: None,
            code_wrapped_heights: None,
            word_wrap: false,
            body_filter_open: false,
            body_filter_query: String::new(),
            headers_filter_open: false,
            headers_filter_query: String::new(),
            focus_filter: false,
            copied_until: None,
        }
    }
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

impl ResponseView {
    pub(super) fn scoped_id(&self, salt: impl std::hash::Hash + std::fmt::Debug) -> egui::Id {
        self.instance_id.with(salt)
    }

    /// Renderer for the formatted body, ignoring the raw toggle.
    pub(super) fn formatted_renderer(&self) -> BodyRenderer {
        if self.json_tree.is_some() {
            return BodyRenderer::JsonTree;
        }
        let Some(response) = self.state.response.as_ref() else {
            return BodyRenderer::Plain;
        };
        match &response.prepared {
            Some(PreparedBody::Markup(_)) => BodyRenderer::HighlightedCode,
            Some(PreparedBody::Yaml { tree, .. }) if tree.is_some() => BodyRenderer::JsonTree,
            Some(PreparedBody::Table(_)) => BodyRenderer::Table,
            Some(PreparedBody::Events(_)) => BodyRenderer::Sse,
            _ if self.code_text.is_some() => BodyRenderer::HighlightedCode,
            _ if response.format.is_image() => BodyRenderer::Image,
            _ if self.state.binary => BodyRenderer::Hex,
            _ => BodyRenderer::Plain,
        }
    }

    pub fn active_body_renderer(&self) -> BodyRenderer {
        if self.state.raw {
            return if self.state.binary {
                BodyRenderer::Hex
            } else {
                BodyRenderer::Plain
            };
        }
        self.formatted_renderer()
    }

    /// Whether a formatted view exists that the raw toggle can switch away from.
    pub(super) fn has_formatted_view(&self) -> bool {
        !matches!(
            self.formatted_renderer(),
            BodyRenderer::Plain | BodyRenderer::Hex
        )
    }

    /// Drop every cache derived from the current [`ResponseState`]: fold/collapse state,
    /// measured heights, raw line index, JSON tree, prepared artifacts, and both inline filters.
    fn reset_derived_view(&mut self) {
        self.json_tree = None;
        self.collapsed.clear();
        self.visible_rows.clear();
        self.max_row_chars = 0;
        self.rows_dirty = false;
        self.json_selection.clear();
        self.wrapped_heights = None;
        self.raw_lines.clear();
        self.max_raw_line_chars = 0;
        self.raw_wrapped_heights = None;
        self.markup = None;
        self.code_text = None;
        self.table = None;
        self.table_col_max_chars.clear();
        self.table_labels.clear();
        self.table_visible_rows.clear();
        self.table_rows_dirty = false;
        self.events = None;
        self.events_visible.clear();
        self.events_rows_dirty = false;
        self.events_heights = None;
        self.events_content_width = 0.0;
        self.image = None;
        self.code_lines.clear();
        self.code_folds.clear();
        self.code_collapse_targets.clear();
        self.code_rows.clear();
        self.code_max_line_chars = 0;
        self.code_rows_dirty = false;
        self.code_collapsed.clear();
        self.code_spans = None;
        self.code_wrapped_heights = None;
        self.body_filter_open = false;
        self.body_filter_query.clear();
        self.headers_filter_open = false;
        self.headers_filter_query.clear();
        self.focus_filter = false;
        self.copied_until = None;
    }

    pub(super) fn mark_body_filter_dirty(&mut self) {
        self.rows_dirty = true;
        self.code_rows_dirty = true;
        self.table_rows_dirty = true;
        self.events_rows_dirty = true;
    }

    /// Rebuild the derived caches (raw line index, JSON tree, prepared artifacts, row dirty
    /// flag) from [`ResponseState`].
    fn derive_from_state(&mut self) {
        let (raw_lines, max_raw_line_chars) = raw::index_raw_lines(&self.state.body_text);
        self.raw_lines = raw_lines;
        self.max_raw_line_chars = max_raw_line_chars;
        let response = self.state.response.as_ref();
        self.json_tree = response.and_then(|resp| {
            resp.json_tree.clone().or_else(|| {
                resp.pretty_json
                    .as_deref()
                    .and_then(JsonTree::parse)
                    .map(Arc::new)
            })
        });
        self.markup = None;
        self.code_text = None;
        self.code_folds.clear();
        self.code_collapse_targets.clear();
        self.table = None;
        self.table_col_max_chars.clear();
        self.table_labels.clear();
        self.events = None;
        if let Some(prepared) = response.and_then(|resp| resp.prepared.as_ref()) {
            match prepared {
                PreparedBody::Markup(document) => {
                    self.markup = Some(document.clone());
                    self.code_text = Some(Arc::from(document.text.as_str()));
                    let (folds, targets) = posterman_core::markup::precompute_folds(document);
                    self.code_folds = folds;
                    self.code_collapse_targets = targets;
                }
                PreparedBody::Yaml { tree, .. } => {
                    self.json_tree = self.json_tree.take().or_else(|| tree.clone());
                }
                PreparedBody::Table(table) => {
                    self.table_col_max_chars = table_view::column_max_chars(table);
                    self.table_labels = table_view::column_labels(table);
                    self.table = Some(table.clone());
                }
                PreparedBody::Events(events) => self.events = Some(events.clone()),
            }
        }
        // Markup or YAML that could not be prepared still gets syntax highlighting.
        if self.code_text.is_none()
            && self.json_tree.is_none()
            && !self.state.binary
            && !self.state.body_text.is_empty()
            && matches!(
                self.state.format,
                ResponseFormat::Xml | ResponseFormat::Html | ResponseFormat::Yaml
            )
        {
            self.code_text = Some(Arc::from(self.state.body_text.as_str()));
        }
        self.code_rows_dirty = self.code_text.is_some();
        self.rows_dirty = self.json_tree.is_some();
        self.table_rows_dirty = self.table.is_some();
        self.events_rows_dirty = self.events.is_some();
    }

    pub fn begin(&mut self, origin: String) {
        self.state.begin(origin);
        self.reset_derived_view();
    }

    pub fn set_pre_send_error(&mut self, origin: String, error: String) {
        self.state.set_pre_send_error(origin, error);
    }

    pub fn finish_with_script(
        &mut self,
        result: anyhow::Result<HttpResponse>,
        report: Option<HookReport>,
    ) {
        self.state.finish_with_script(result, report);
        self.reset_derived_view();
        self.derive_from_state();
    }

    /// Move the panel state out so it can be cached for the request it belongs to.
    /// The panel is left empty; call [`ResponseView::load_state`] right after.
    pub fn take_state(&mut self) -> ResponseState {
        self.reset_derived_view();
        std::mem::take(&mut self.state)
    }

    /// Show a state captured earlier for another request. Only the response itself is
    /// restored: the Body/Headers/Scripts tab, raw toggle, filters, folding, and selection
    /// return to their defaults (selecting Scripts automatically when only a script report
    /// is present).
    pub fn load_state(&mut self, state: ResponseState) {
        let scripts_only = state.response.is_none() && state.script_report.is_some();
        self.state = state;
        self.state.pending = false;
        self.state.tab = if scripts_only {
            ResponseTab::Scripts
        } else {
            ResponseTab::default()
        };
        self.state.raw = false;
        self.reset_derived_view();
        self.derive_from_state();
    }

    pub(super) fn copy_to_clipboard(&mut self, ctx: &egui::Context, text: String, now: f64) {
        ctx.copy_text(text);
        self.copied_until = Some(now + COPY_FEEDBACK_SECS);
    }

    pub(super) fn ensure_visible_rows(&mut self) {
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
        self.json_selection.clear();
        self.rows_dirty = false;
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        split: &mut SplitDirection,
    ) -> Option<ResponseAction> {
        ui.push_id(self.instance_id, |ui| self.show_inner(ui, split))
            .inner
    }

    fn show_inner(
        &mut self,
        ui: &mut egui::Ui,
        split: &mut SplitDirection,
    ) -> Option<ResponseAction> {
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

        let has_script_report = self.state.script_report.is_some();

        // 3. Pending state (with immediate Cancel button).
        if self.state.pending {
            return self
                .show_idle_card(ui, &p)
                .then_some(ResponseAction::Cancel);
        }

        // 4. Full error card when there is neither a response nor a script report.
        if self.state.response.is_none() && !has_script_report {
            if let Some(error) = self.state.error.clone() {
                self.show_full_error_card(ui, error, copied_recently, now, &p);
            } else {
                self.show_idle_card(ui, &p);
            }
            return None;
        }

        // 4b. Non-destructive pre-send error banner above a preserved response (only when a response exists).
        if self.state.response.is_some()
            && let Some(error) = self.state.error.clone()
        {
            self.show_error_banner(ui, error, copied_recently, now, &p);
        }

        // 5. Sub-toolbar: Body | Headers | Scripts tabs + Explorer-style icon actions.
        ui.add_space(4.0);
        let renderer = self.active_body_renderer();
        let has_formatted = self.has_formatted_view();
        let filter_target = match self.state.tab {
            ResponseTab::Body if !self.state.raw => match renderer {
                BodyRenderer::JsonTree => Some(toolbar::FilterTarget::JsonTree),
                BodyRenderer::HighlightedCode => Some(toolbar::FilterTarget::Code),
                BodyRenderer::Table => Some(toolbar::FilterTarget::Table),
                BodyRenderer::Sse => Some(toolbar::FilterTarget::Events),
                BodyRenderer::Image | BodyRenderer::Hex | BodyRenderer::Plain => None,
            },
            ResponseTab::Body => None,
            ResponseTab::Headers
                if self
                    .state
                    .response
                    .as_ref()
                    .is_some_and(|response| !response.headers.is_empty()) =>
            {
                Some(toolbar::FilterTarget::Headers)
            }
            ResponseTab::Headers | ResponseTab::Scripts => None,
        };
        let can_filter = filter_target.is_some();

        let copy_text = self.show_sub_toolbar(ui, &p, copied_recently, has_formatted, can_filter);
        if let Some(text) = copy_text {
            self.copy_to_clipboard(ui.ctx(), text, now);
        }

        // 6. Optional Explorer-style inline filter bar (independent per tab).
        let active_filter_open = match self.state.tab {
            ResponseTab::Body => self.body_filter_open,
            ResponseTab::Headers => self.headers_filter_open,
            ResponseTab::Scripts => false,
        };
        if active_filter_open && let Some(target) = filter_target {
            ui.add_space(4.0);
            self.show_filter_bar(ui, &p, target);
        }

        ui.add_space(4.0);

        // 7. Main content card.
        match self.state.tab {
            ResponseTab::Body => {
                if self.state.response.is_some() {
                    match renderer {
                        BodyRenderer::JsonTree => self.show_json_body_card(ui, &p, now),
                        BodyRenderer::HighlightedCode => self.show_code_body_card(ui, &p),
                        BodyRenderer::Table => self.show_table_body_card(ui, &p, now),
                        BodyRenderer::Sse => self.show_events_body_card(ui, &p, now),
                        BodyRenderer::Image => self.show_image_body_card(ui, &p),
                        BodyRenderer::Hex | BodyRenderer::Plain => self.show_raw_body_card(ui, &p),
                    }
                } else if let Some(error) = self.state.error.clone() {
                    self.show_full_error_card(ui, error, copied_recently, now, &p);
                } else {
                    self.show_idle_card(ui, &p);
                }
                None
            }
            ResponseTab::Headers => {
                if self.state.response.is_some() {
                    self.show_headers_card(ui, &p, now);
                } else if let Some(error) = self.state.error.clone() {
                    self.show_full_error_card(ui, error, copied_recently, now, &p);
                } else {
                    self.show_idle_card(ui, &p);
                }
                None
            }
            ResponseTab::Scripts => self
                .show_scripts_card(ui, &p)
                .map(ResponseAction::JumpToScript),
        }
    }

    fn show_full_error_card(
        &mut self,
        ui: &mut egui::Ui,
        error: String,
        copied_recently: bool,
        now: f64,
        p: &Palette,
    ) {
        ui.add_space(4.0);
        let mut copy_err = false;
        theme::response_card_frame(p).show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(self.scoped_id("response_error"))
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
                                    if toolbar::copy_icon_button(
                                        ui,
                                        "Copy error",
                                        "Copy error message",
                                        copied_recently,
                                        true,
                                        p,
                                    ) {
                                        copy_err = true;
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        theme::hairline(ui, p);
                        ui.add_space(6.0);
                        ui.add(
                            egui::Label::new(egui::RichText::new(error.as_str()).color(p.danger))
                                .selectable(true)
                                .wrap(),
                        );
                    });
                });
        });
        if copy_err {
            self.copy_to_clipboard(ui.ctx(), error, now);
        }
    }

    fn show_idle_card(&self, ui: &mut egui::Ui, p: &Palette) -> bool {
        let mut cancel_clicked = false;
        ui.add_space(4.0);
        theme::response_card_frame(p).show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(self.scoped_id("response_empty"))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    theme::response_content_frame().show(ui, |ui| {
                        if self.state.pending {
                            ui.vertical_centered(|ui| {
                                ui.add_space(20.0);
                                ui.spinner();
                                ui.add_space(6.0);
                                ui.label(
                                    egui::RichText::new("Waiting for response…")
                                        .strong()
                                        .color(p.text),
                                );
                                ui.label(egui::RichText::new("30 s timeout").small().color(p.weak));
                                ui.add_space(10.0);
                                if ui.add(theme::danger(p, "Cancel")).clicked() {
                                    cancel_clicked = true;
                                }
                            });
                        } else {
                            let hint = format!(
                                "Place the cursor in a request and press {}, or click Send.",
                                theme::shortcut_label("Enter")
                            );
                            theme::empty_state(
                                ui,
                                Some(icons::INBOX),
                                "No response yet",
                                Some(&hint),
                                None,
                                p,
                            );
                        }
                    });
                });
        });
        cancel_clicked
    }

    fn show_error_banner(
        &mut self,
        ui: &mut egui::Ui,
        error: String,
        copied_recently: bool,
        now: f64,
        p: &Palette,
    ) {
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
                            p,
                        )
                        .on_hover_text("Dismiss error banner")
                        .clicked()
                        {
                            dismiss = true;
                        }
                        if toolbar::copy_icon_button(
                            ui,
                            "Copy error",
                            "Copy error message",
                            copied_recently,
                            true,
                            p,
                        ) {
                            copy_err = true;
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(
                                icons::rich(ui.ctx(), icons::ALERT_CIRCLE)
                                    .size(13.0)
                                    .color(p.danger),
                            );
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(error.as_str()).small().color(p.danger),
                                )
                                .selectable(true)
                                .truncate(),
                            )
                            .on_hover_text(&error);
                        });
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
}

/// Whether an SSE event contains `query` in any of its fields.
pub(super) fn event_matches(event: &posterman_core::sse::SseEvent, query: &str) -> bool {
    contains_ascii_case_insensitive(event.data.as_str(), query)
        || event
            .event
            .as_deref()
            .is_some_and(|name| contains_ascii_case_insensitive(name, query))
        || event
            .id
            .as_deref()
            .is_some_and(|id| contains_ascii_case_insensitive(id, query))
        || event
            .comments
            .iter()
            .any(|comment| contains_ascii_case_insensitive(comment, query))
}

#[cfg(test)]
mod tests {
    use super::*;
    use posterman_core::response::{prepare_body, prepare_json, resolve_format};
    use posterman_core::response_format::{ResponseFormat, header_content_type};
    use std::time::Duration;

    fn view(headers: &[(&str, &str)], body: &[u8]) -> ResponseView {
        let headers: Vec<(String, String)> = headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        let format = resolve_format(&headers, body, false);
        let (pretty_json, json_tree) = if format == ResponseFormat::Json {
            prepare_json(body)
        } else {
            (None, None)
        };
        let prepared = prepare_body(format, body, header_content_type(&headers));
        let mut state = ResponseState::default();
        state.begin("test".into());
        state.finish(Ok(HttpResponse {
            status: 200,
            reason: "OK".into(),
            url: "http://localhost".into(),
            elapsed: Duration::ZERO,
            headers,
            body: body.to_vec(),
            pretty_json,
            json_tree,
            format,
            prepared,
        }));
        let mut view = ResponseView::default();
        view.load_state(state);
        view
    }

    #[test]
    fn picks_a_renderer_per_detected_format_and_honors_the_raw_toggle() {
        let json = view(&[("Content-Type", "application/json")], br#"{"a":1}"#);
        assert_eq!(json.state.format, ResponseFormat::Json);
        assert_eq!(json.active_body_renderer(), BodyRenderer::JsonTree);
        assert!(json.has_formatted_view());

        let xml = view(&[("Content-Type", "text/xml")], b"<root><a>1</a></root>");
        assert_eq!(xml.active_body_renderer(), BodyRenderer::HighlightedCode);
        assert!(xml.markup.is_some());

        let yaml = view(&[("Content-Type", "application/yaml")], b"a: 1\n");
        assert_eq!(yaml.active_body_renderer(), BodyRenderer::JsonTree);
        assert!(yaml.json_tree.is_some());

        let csv = view(&[("Content-Type", "text/csv")], b"a,b\n1,2\n");
        assert_eq!(csv.active_body_renderer(), BodyRenderer::Table);
        assert!(csv.table.is_some());

        let sse = view(&[("Content-Type", "text/event-stream")], b"data: x\n\n");
        assert_eq!(sse.active_body_renderer(), BodyRenderer::Sse);
        assert!(sse.events.is_some());

        let image = view(&[("Content-Type", "image/png")], b"\x89PNG\r\n\x1a\n\x00");
        assert_eq!(image.active_body_renderer(), BodyRenderer::Image);
        assert_eq!(image.state.format.label(), "PNG");

        let plain = view(&[("Content-Type", "text/plain")], b"hello");
        assert_eq!(plain.active_body_renderer(), BodyRenderer::Plain);
        assert!(!plain.has_formatted_view());

        // Raw view falls back to the exact body text (or a hex preview for binary).
        let mut raw_xml = view(&[("Content-Type", "text/xml")], b"<root><a>1</a></root>");
        raw_xml.state.raw = true;
        assert_eq!(raw_xml.active_body_renderer(), BodyRenderer::Plain);
        let mut raw_image = view(&[("Content-Type", "image/png")], b"\x89PNG\r\n\x1a\n\x00");
        raw_image.state.raw = true;
        assert_eq!(raw_image.active_body_renderer(), BodyRenderer::Hex);
    }

    #[test]
    fn unparseable_bodies_fall_back_to_highlighted_text_or_hex() {
        // Malformed markup keeps its exact text but still gets syntax highlighting.
        let broken_xml = view(&[("Content-Type", "text/xml")], b"<root><a></root>");
        assert_eq!(
            broken_xml.active_body_renderer(),
            BodyRenderer::HighlightedCode
        );
        assert!(broken_xml.markup.is_none());
        assert_eq!(broken_xml.code_text.as_deref(), Some("<root><a></root>"));

        // YAML that cannot be parsed falls back to highlighted source instead of the tree.
        let broken_yaml = view(&[("Content-Type", "application/yaml")], b"key: [unclosed");
        assert_eq!(
            broken_yaml.active_body_renderer(),
            BodyRenderer::HighlightedCode
        );
        assert!(broken_yaml.json_tree.is_none());
        assert_eq!(broken_yaml.code_text.as_deref(), Some("key: [unclosed"));

        let binary = view(
            &[("Content-Type", "application/octet-stream")],
            &[0, 255, 1],
        );
        assert_eq!(binary.active_body_renderer(), BodyRenderer::Hex);
        assert!(!binary.has_formatted_view());
    }
}
