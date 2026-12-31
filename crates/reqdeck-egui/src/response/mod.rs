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
    theme::{self, ButtonTone, Palette},
};
use eframe::egui::{self, Margin, Stroke, Vec2};
use reqdeck_core::{
    csv_table::CsvTable,
    http::HttpResponse,
    json_tree::{JsonRow, JsonTree},
    response::{PreparedResponseBody, ResponseState, ResponseTab},
    response_format::ResponseFormat,
    script::{HookReport, ScriptLocation},
    sse::SseStream,
};
use std::{
    collections::{HashMap, HashSet},
    ops::{Deref, Range},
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

pub type SplitDirection = reqdeck_core::state::SplitPreference;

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

#[derive(Default)]
pub(super) struct RawViewState {
    pub lines: Vec<Range<usize>>,
    pub max_line_chars: usize,
    pub wrapped_heights: Option<WrappedHeightCache>,
}

pub(super) struct JsonViewState {
    pub tree: Arc<JsonTree>,
    pub collapsed: HashSet<usize>,
    pub visible_rows: Vec<JsonRow>,
    pub max_row_chars: usize,
    pub rows_dirty: bool,
    pub view_rev: u64,
    row_cache: json_view::JsonRowCache,
    pub selection: selection::JsonSelection,
    pub wrapped_heights: Option<WrappedHeightCache>,
}

impl JsonViewState {
    fn new(tree: Arc<JsonTree>) -> Self {
        Self {
            tree,
            collapsed: HashSet::new(),
            visible_rows: Vec::new(),
            max_row_chars: 0,
            rows_dirty: true,
            view_rev: 0,
            row_cache: json_view::JsonRowCache::default(),
            selection: selection::JsonSelection::default(),
            wrapped_heights: None,
        }
    }
}

pub(super) struct CodeViewState {
    pub text: Arc<str>,
    pub lines: Vec<Range<usize>>,
    pub max_line_chars: usize,
    pub folds: HashMap<usize, usize>,
    pub collapse_targets: Vec<usize>,
    pub rows: Vec<reqdeck_core::markup::CodeRow>,
    pub rows_dirty: bool,
    pub collapsed: HashSet<usize>,
    pub spans: Option<Arc<Vec<reqdeck_core::highlight::Span>>>,
    pub wrapped_heights: Option<WrappedHeightCache>,
}

impl CodeViewState {
    fn new(text: Arc<str>, folds: HashMap<usize, usize>, collapse_targets: Vec<usize>) -> Self {
        let (lines, max_line_chars) = reqdeck_core::response::index_lines(&text);
        Self {
            text,
            lines,
            max_line_chars,
            folds,
            collapse_targets,
            rows: Vec::new(),
            rows_dirty: true,
            collapsed: HashSet::new(),
            spans: None,
            wrapped_heights: None,
        }
    }
}

pub(super) struct TableViewState {
    pub table: Arc<CsvTable>,
    pub col_max_chars: Vec<usize>,
    pub labels: Vec<String>,
    pub visible_rows: Vec<usize>,
    pub rows_dirty: bool,
}

impl TableViewState {
    fn new(table: Arc<CsvTable>) -> Self {
        let col_max_chars = table.column_max_chars(table_view::MAX_COLUMN_CHARS);
        let labels = table.column_labels();
        Self {
            table,
            col_max_chars,
            labels,
            visible_rows: Vec::new(),
            rows_dirty: true,
        }
    }
}

pub(super) struct SseViewState {
    pub events: Arc<SseStream>,
    pub visible: Vec<usize>,
    pub rows_dirty: bool,
    pub heights: Option<WrappedHeightCache>,
    pub content_width: f32,
    /// Lazily cached JSON syntax spans per event index (`None` = plain text, `Some` = JSON).
    pub data_spans: HashMap<usize, Option<Vec<reqdeck_core::highlight::Span>>>,
}

impl SseViewState {
    fn new(events: Arc<SseStream>) -> Self {
        Self {
            events,
            visible: Vec::new(),
            rows_dirty: true,
            heights: None,
            content_width: 0.0,
            data_spans: HashMap::new(),
        }
    }
}

#[derive(Default)]
pub(super) enum BodyViewState {
    #[default]
    Empty,
    Json(Box<JsonViewState>),
    Code(Box<CodeViewState>),
    Table(TableViewState),
    Sse(SseViewState),
    Image(Option<image_view::ImageState>),
}

impl BodyViewState {
    pub(super) fn invalidate_wrapped_heights(&mut self) {
        match self {
            Self::Json(json) => {
                json.wrapped_heights = None;
                json.row_cache.clear();
            }
            Self::Code(code) => code.wrapped_heights = None,
            Self::Sse(sse) => sse.heights = None,
            Self::Empty | Self::Table(_) | Self::Image(_) => {}
        }
    }

    pub(super) fn can_collapse(&self) -> bool {
        match self {
            Self::Json(json) => json.tree.can_collapse_all(&json.collapsed),
            Self::Code(code) => code
                .collapse_targets
                .iter()
                .any(|open| !code.collapsed.contains(open)),
            _ => false,
        }
    }

    pub(super) fn can_expand(&self) -> bool {
        match self {
            Self::Json(json) => !json.collapsed.is_empty(),
            Self::Code(code) => !code.collapsed.is_empty(),
            _ => false,
        }
    }

    pub(super) fn collapse_all(&mut self) {
        match self {
            Self::Code(code) => {
                for &open in &code.collapse_targets {
                    code.collapsed.insert(open);
                }
                code.rows_dirty = true;
            }
            Self::Json(json) => {
                for id in json.tree.collapse_all_targets() {
                    json.collapsed.insert(id);
                }
                json.rows_dirty = true;
            }
            _ => {}
        }
    }

    pub(super) fn expand_all(&mut self) {
        match self {
            Self::Code(code) => {
                code.collapsed.clear();
                code.rows_dirty = true;
            }
            Self::Json(json) => {
                json.collapsed.clear();
                json.rows_dirty = true;
            }
            _ => {}
        }
    }
}

pub struct ResponseView {
    /// Instance-scoped ID salt so multiple response panels (e.g. response history/diff)
    /// never collide on scroll areas or filter inputs.
    pub(super) instance_id: egui::Id,
    pub(super) image_decode_gen: Arc<AtomicU64>,
    pub(super) state: ResponseState,
    pub(super) body_view: BodyViewState,
    pub(super) raw_view: RawViewState,
    /// Scale the image preview to the panel width instead of showing native pixels.
    pub image_fit: bool,
    pub word_wrap: bool,
    pub body_filter_open: bool,
    pub body_filter_query: String,
    pub headers_filter_open: bool,
    pub headers_filter_query: String,
    pub(super) headers_visible: Vec<usize>,
    pub(super) headers_rows_dirty: bool,
    pub(super) focus_filter: bool,
    pub(super) copied_until: Option<f64>,
    /// Whether the panel sits below the request, where content needs no card around it.
    pub(super) flat: bool,
}

impl Default for ResponseView {
    fn default() -> Self {
        Self {
            instance_id: egui::Id::unique(("response_view", next_response_view_id())),
            image_decode_gen: Arc::new(AtomicU64::new(0)),
            state: ResponseState::default(),
            body_view: BodyViewState::Empty,
            raw_view: RawViewState::default(),
            image_fit: true,
            word_wrap: false,
            body_filter_open: false,
            body_filter_query: String::new(),
            headers_filter_open: false,
            headers_filter_query: String::new(),
            headers_visible: Vec::new(),
            headers_rows_dirty: true,
            focus_filter: false,
            copied_until: None,
            flat: false,
        }
    }
}

impl Deref for ResponseView {
    type Target = ResponseState;

    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

impl ResponseView {
    pub fn script_report(&self) -> Option<&reqdeck_core::script::HookReport> {
        self.state.script_report.as_ref()
    }

    pub(super) fn scoped_id(&self, salt: impl std::hash::Hash + std::fmt::Debug) -> egui::Id {
        self.instance_id.with(salt)
    }

    #[cfg(test)]
    pub(crate) fn has_json_selection(&self) -> bool {
        matches!(&self.body_view, BodyViewState::Json(json) if json.selection.has_selection())
    }

    #[cfg(test)]
    pub(crate) fn is_decoding_image(&self) -> bool {
        matches!(
            &self.body_view,
            BodyViewState::Image(Some(image_view::ImageState::Decoding { .. }))
        )
    }

    #[cfg(test)]
    pub(crate) fn events_heights(&self) -> Option<&WrappedHeightCache> {
        match &self.body_view {
            BodyViewState::Sse(sse) => sse.heights.as_ref(),
            _ => None,
        }
    }

    /// Renderer for the formatted body, ignoring the raw toggle.
    pub(super) fn formatted_renderer(&self) -> BodyRenderer {
        match &self.body_view {
            BodyViewState::Json(_) => BodyRenderer::JsonTree,
            BodyViewState::Code(_) => BodyRenderer::HighlightedCode,
            BodyViewState::Table(_) => BodyRenderer::Table,
            BodyViewState::Sse(_) => BodyRenderer::Sse,
            BodyViewState::Image(_) => BodyRenderer::Image,
            BodyViewState::Empty => {
                if self.state.binary {
                    BodyRenderer::Hex
                } else {
                    BodyRenderer::Plain
                }
            }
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
        !matches!(self.body_view, BodyViewState::Empty)
    }

    /// Drop every cache derived from the current [`ResponseState`]: active body renderer state,
    /// raw line index, and both inline filters.
    fn reset_derived_view(&mut self) {
        self.image_decode_gen.fetch_add(1, Ordering::AcqRel);
        self.body_view = BodyViewState::Empty;
        self.raw_view = RawViewState::default();
        self.body_filter_open = false;
        self.body_filter_query.clear();
        self.headers_filter_open = false;
        self.headers_filter_query.clear();
        self.headers_visible.clear();
        self.headers_rows_dirty = true;
        self.focus_filter = false;
        self.copied_until = None;
    }

    pub(super) fn mark_body_filter_dirty(&mut self) {
        match &mut self.body_view {
            BodyViewState::Json(json) => json.rows_dirty = true,
            BodyViewState::Code(code) => code.rows_dirty = true,
            BodyViewState::Table(table) => table.rows_dirty = true,
            BodyViewState::Sse(sse) => sse.rows_dirty = true,
            BodyViewState::Empty | BodyViewState::Image(_) => {}
        }
    }

    pub(super) fn clear_body_filter(&mut self) {
        self.body_filter_query.clear();
        self.focus_filter = true;
        self.mark_body_filter_dirty();
    }

    pub(super) fn clear_headers_filter(&mut self) {
        self.headers_filter_query.clear();
        self.focus_filter = true;
        self.headers_rows_dirty = true;
    }

    /// Rebuild the derived caches (raw line index and active body renderer state) from
    /// [`ResponseState`].
    fn derive_from_state(&mut self) {
        let (lines, max_line_chars) = reqdeck_core::response::index_lines(&self.state.body_text);
        self.raw_view = RawViewState {
            lines,
            max_line_chars,
            wrapped_heights: None,
        };
        let Some(response) = self.state.response.as_ref() else {
            self.body_view = BodyViewState::Empty;
            return;
        };

        if let Some(tree) = response.json_tree.clone() {
            self.body_view = BodyViewState::Json(Box::new(JsonViewState::new(tree)));
            return;
        }

        if let Some(prepared) = response.prepared.as_ref() {
            match prepared {
                PreparedResponseBody::Markup(document) => {
                    let (folds, targets) = reqdeck_core::markup::precompute_folds(document);
                    self.body_view = BodyViewState::Code(Box::new(CodeViewState::new(
                        Arc::from(document.text.as_str()),
                        folds,
                        targets,
                    )));
                    return;
                }
                PreparedResponseBody::Yaml {
                    tree: Some(tree), ..
                } => {
                    self.body_view =
                        BodyViewState::Json(Box::new(JsonViewState::new(tree.clone())));
                    return;
                }
                PreparedResponseBody::Yaml { tree: None, .. } => {}
                PreparedResponseBody::Table(table) => {
                    self.body_view = BodyViewState::Table(TableViewState::new(table.clone()));
                    return;
                }
                PreparedResponseBody::Events(events) => {
                    self.body_view = BodyViewState::Sse(SseViewState::new(events.clone()));
                    return;
                }
            }
        }

        // Markup or YAML that could not be prepared still gets syntax highlighting.
        if !self.state.binary
            && !self.state.body_text.is_empty()
            && matches!(
                self.state.format,
                ResponseFormat::Xml | ResponseFormat::Html | ResponseFormat::Yaml
            )
        {
            self.body_view = BodyViewState::Code(Box::new(CodeViewState::new(
                Arc::from(self.state.body_text.as_str()),
                HashMap::new(),
                Vec::new(),
            )));
            return;
        }

        if response.format.is_image() {
            self.body_view = BodyViewState::Image(None);
            return;
        }

        self.body_view = BodyViewState::Empty;
    }

    pub fn set_tab(&mut self, tab: ResponseTab) {
        self.state.tab = tab;
    }

    pub fn cancel_pending(&mut self) {
        if self.state.pending {
            self.state.pending = false;
            self.state.origin.clear();
        }
    }

    pub fn begin(&mut self, origin: String) {
        self.state.begin(origin);
        self.reset_derived_view();
    }

    pub fn set_pre_send_error(&mut self, origin: String, error: String) {
        self.state.set_pre_send_error(origin, error);
    }

    pub fn finish_request(
        &mut self,
        origin: String,
        result: anyhow::Result<HttpResponse>,
        report: Option<HookReport>,
        cached_as: Option<String>,
    ) {
        self.state.origin = origin;
        self.state.finish_with_script(result, report);
        self.state.cached_as = cached_as;
        self.reset_derived_view();
        self.derive_from_state();
    }

    /// Update the cached request name shown in response metadata / Copy response ref after an
    /// in-place `# @name` rename.
    pub fn rename_cached_as(&mut self, old: &str, new: &str) {
        if self.state.cached_as.as_deref() == Some(old) {
            self.state.cached_as = Some(new.to_owned());
        }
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
        let BodyViewState::Json(json) = &mut self.body_view else {
            return;
        };
        if !json.rows_dirty {
            return;
        }
        json.visible_rows = json
            .tree
            .visible_rows(&json.collapsed, &self.body_filter_query);
        json.max_row_chars = json
            .visible_rows
            .iter()
            .map(|row| {
                let text_chars = json
                    .tree
                    .row_fast_ascii_len(row)
                    .unwrap_or_else(|| json.tree.row_display_text(row).chars().count());
                row.depth * 2 + text_chars + 4
            })
            .max()
            .unwrap_or(0);
        json.wrapped_heights = None;
        json.view_rev = json.view_rev.wrapping_add(1);
        json.row_cache.clear();
        json.selection.clear();
        json.rows_dirty = false;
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

        self.flat = *split == SplitDirection::Horizontal;
        let has_script_report = self.state.script_report.is_some();
        let gap = 12.0 - ui.spacing().item_spacing.y;

        // 1. Pending state (with immediate Cancel button).
        if self.state.pending {
            self.show_title_row(ui, split, &p);
            ui.add_space(gap);
            return self.show_idle(ui, &p).then_some(ResponseAction::Cancel);
        }

        // 2. Full error card when there is neither a response nor a script report.
        if self.state.response.is_none() && !has_script_report {
            self.show_title_row(ui, split, &p);
            ui.add_space(gap);
            if let Some(error) = self.state.error.clone() {
                self.show_full_error_card(ui, error, copied_recently, now, &p);
            } else {
                self.show_idle(ui, &p);
            }
            return None;
        }

        // 3. Tabs, status, and actions.
        let renderer = self.active_body_renderer();
        let filter_target = match self.state.tab {
            ResponseTab::Body => match renderer {
                BodyRenderer::JsonTree => Some(toolbar::FilterTarget::JsonTree),
                BodyRenderer::HighlightedCode => Some(toolbar::FilterTarget::Code),
                BodyRenderer::Table => Some(toolbar::FilterTarget::Table),
                BodyRenderer::Sse => Some(toolbar::FilterTarget::Events),
                BodyRenderer::Image | BodyRenderer::Hex | BodyRenderer::Plain => None,
            },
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

        let copy_text = self.show_tab_row(ui, split, &p, copied_recently, filter_target.is_some());
        if let Some(text) = copy_text {
            self.copy_to_clipboard(ui.ctx(), text, now);
        }
        ui.add_space(gap);

        // 4. Non-destructive pre-send error banner above a preserved response.
        if self.state.response.is_some()
            && let Some(error) = self.state.error.clone()
        {
            self.show_error_banner(ui, error, copied_recently, now, &p);
            ui.add_space(gap);
        }

        // 5. Optional inline filter bar (independent per tab).
        let active_filter_open = match self.state.tab {
            ResponseTab::Body => self.body_filter_open,
            ResponseTab::Headers => self.headers_filter_open,
            ResponseTab::Scripts => false,
        };
        if active_filter_open && let Some(target) = filter_target {
            self.show_filter_bar(ui, &p, target);
            ui.add_space(gap);
        }

        // 6. Main content card.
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
                    self.show_idle(ui, &p);
                }
                None
            }
            ResponseTab::Headers => {
                if self.state.response.is_some() {
                    self.show_headers_card(ui, &p, now);
                } else if let Some(error) = self.state.error.clone() {
                    self.show_full_error_card(ui, error, copied_recently, now, &p);
                } else {
                    self.show_idle(ui, &p);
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
        let mut copy_err = false;
        theme::response_card_frame(p, self.flat).show(ui, |ui| {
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

    fn show_idle(&self, ui: &mut egui::Ui, p: &Palette) -> bool {
        let mut cancel_clicked = false;
        let content_h = 72.0;
        let top_pad = ((ui.available_height() - content_h) * 0.5 - 12.0).max(4.0);
        egui::ScrollArea::vertical()
            .id_salt(self.scoped_id("response_empty"))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(top_pad);
                ui.vertical_centered(|ui| {
                    let title = |text: &str| egui::RichText::new(text).size(15.0).color(p.text);
                    let hint = |text: String| egui::RichText::new(text).small().color(p.weak);
                    if self.state.pending {
                        ui.spinner();
                        ui.add_space(4.0);
                        ui.label(title("Waiting for response…"));
                        ui.label(hint(format!(
                            "{} s timeout",
                            reqdeck_core::http::REQUEST_TIMEOUT.as_secs()
                        )));
                        ui.add_space(8.0);
                        cancel_clicked =
                            theme::text_button(ui, "Cancel", ButtonTone::Secondary, false, true, p)
                                .clicked();
                    } else {
                        ui.label(title("No response yet"));
                        ui.add_space(2.0);
                        ui.label(
                            egui::RichText::new("Send a request to see the result here.")
                                .color(p.weak),
                        );
                        ui.add_space(2.0);
                        ui.label(hint(format!(
                            "{} sends the active request",
                            theme::shortcut_label("Enter")
                        )));
                    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use reqdeck_core::response::{prepare_body, prepare_json, resolve_format};
    use reqdeck_core::response_format::{ResponseFormat, header_content_type};
    use std::time::Duration;

    fn view(headers: &[(&str, &str)], body: &[u8]) -> ResponseView {
        let headers: Vec<(String, String)> = headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        let format = resolve_format(&headers, body, false);
        let json_tree = if format == ResponseFormat::Json {
            prepare_json(body)
        } else {
            None
        };
        let prepared = prepare_body(format, body, header_content_type(&headers));
        let mut state = ResponseState::default();
        state.begin("test".into());
        state.finish_with_script(
            Ok(HttpResponse {
                status: 200,
                reason: "OK".into(),
                url: "http://localhost".into(),
                elapsed: Duration::ZERO,
                headers,
                body: body.to_vec(),
                json_tree,
                format,
                prepared,
            }),
            None,
        );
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
        assert!(matches!(xml.body_view, BodyViewState::Code(ref code) if !code.folds.is_empty()));

        let yaml = view(&[("Content-Type", "application/yaml")], b"a: 1\n");
        assert_eq!(yaml.active_body_renderer(), BodyRenderer::JsonTree);
        assert!(matches!(yaml.body_view, BodyViewState::Json(_)));

        let csv = view(&[("Content-Type", "text/csv")], b"a,b\n1,2\n");
        assert_eq!(csv.active_body_renderer(), BodyRenderer::Table);
        assert!(matches!(csv.body_view, BodyViewState::Table(_)));

        let sse = view(&[("Content-Type", "text/event-stream")], b"data: x\n\n");
        assert_eq!(sse.active_body_renderer(), BodyRenderer::Sse);
        assert!(matches!(sse.body_view, BodyViewState::Sse(_)));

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
        assert!(matches!(
            broken_xml.body_view,
            BodyViewState::Code(ref code)
                if code.folds.is_empty() && code.text.as_ref() == "<root><a></root>"
        ));

        // YAML that cannot be parsed falls back to highlighted source instead of the tree.
        let broken_yaml = view(&[("Content-Type", "application/yaml")], b"key: [unclosed");
        assert_eq!(
            broken_yaml.active_body_renderer(),
            BodyRenderer::HighlightedCode
        );
        assert!(matches!(
            broken_yaml.body_view,
            BodyViewState::Code(ref code) if code.text.as_ref() == "key: [unclosed"
        ));

        let binary = view(
            &[("Content-Type", "application/octet-stream")],
            &[0, 255, 1],
        );
        assert_eq!(binary.active_body_renderer(), BodyRenderer::Hex);
        assert!(!binary.has_formatted_view());
    }
}
