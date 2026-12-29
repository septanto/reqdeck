use crate::{
    icons,
    theme::{self, Palette, Tip},
};
use eframe::egui::{self, Color32, FontId, Margin, Sense, Stroke, Vec2};
use reqdeck_core::finder::{
    FileEntry, FinderItem, FinderScope, MatchHighlights, RequestEntry, RequestTarget,
    WorkspaceFinder,
};
use std::{
    ops::{Deref, DerefMut},
    path::PathBuf,
};

const PALETTE_MAX_WIDTH: f32 = 620.0;
const PALETTE_MIN_WIDTH: f32 = 320.0;
const PAD_X: f32 = 16.0;
const LIST_PAD: f32 = 6.0;
/// Aligns row text with the search field and tabs above the list.
const ROW_PAD_X: f32 = PAD_X - LIST_PAD;
const ROW_HEIGHT: f32 = 32.0;
/// Method (or `File`) column in front of titles.
const KIND_SLOT_WIDTH: f32 = 56.0;
const MIN_TEXT_WIDTH: f32 = 32.0;
const PAGE_JUMP_ROWS: isize = 8;

#[derive(Debug, PartialEq, Eq)]
pub enum FinderAction {
    OpenFile(PathBuf),
    OpenRequest(RequestTarget),
    Cancel,
}

impl FinderAction {
    pub(crate) fn from_item(item: &FinderItem) -> Self {
        match item {
            FinderItem::File(file) => Self::OpenFile(file.path.clone()),
            FinderItem::Request(req) => Self::OpenRequest(req.to_target()),
        }
    }
}

pub struct QuickFinder {
    inner: WorkspaceFinder,
    focus_query: bool,
    pub error: Option<String>,
}

impl Deref for QuickFinder {
    type Target = WorkspaceFinder;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for QuickFinder {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl QuickFinder {
    pub fn new(inner: WorkspaceFinder) -> Self {
        Self {
            inner,
            focus_query: true,
            error: None,
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Option<FinderAction> {
        let initial = self.focus_query;
        let (enter, up, down, page_up, page_down, tab_back, tab_forward) = ctx.input_mut(|input| {
            (
                input.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                input.consume_key(egui::Modifiers::NONE, egui::Key::PageUp),
                input.consume_key(egui::Modifiers::NONE, egui::Key::PageDown),
                input.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab),
                input.consume_key(egui::Modifiers::NONE, egui::Key::Tab),
            )
        });

        let mut scope_changed = false;
        if tab_back {
            self.inner.cycle_scope(-1);
            self.focus_query = true;
            scope_changed = true;
        } else if tab_forward {
            self.inner.cycle_scope(1);
            self.focus_query = true;
            scope_changed = true;
        }

        let p = Palette::of(ctx);
        let content_rect = ctx.content_rect();
        let width = PALETTE_MAX_WIDTH.min((content_rect.width() - 40.0).max(PALETTE_MIN_WIDTH));
        let top_offset = (content_rect.height() * 0.14).clamp(32.0, 110.0);
        let list_max_height = (content_rect.height() - top_offset - 200.0).clamp(160.0, 380.0);

        let modal_id = egui::Id::unique("quick_finder");
        let palette_frame = egui::Frame::new()
            .fill(p.window)
            .corner_radius(8)
            .inner_margin(Margin::same(0))
            .stroke(Stroke::new(1.0, p.border))
            .shadow(p.modal_shadow());

        let mut action = None;
        let modal = egui::Modal::new(modal_id)
            .area(
                egui::Modal::default_area(modal_id)
                    .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, top_offset)),
            )
            .frame(palette_frame)
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);

                // Search field
                let query_changed = self.show_search_header(ui, &p);
                if query_changed {
                    self.error = None;
                }

                if up {
                    self.inner.move_selection(-1);
                }
                if down {
                    self.inner.move_selection(1);
                }
                if page_up {
                    self.inner.move_page(-PAGE_JUMP_ROWS);
                }
                if page_down {
                    self.inner.move_page(PAGE_JUMP_ROWS);
                }

                // Inline error strip (e.g. autosave failed when jumping)
                if let Some(error) = &self.error {
                    egui::Frame::new()
                        .fill(p.active_tint(p.danger))
                        .inner_margin(Margin::symmetric(PAD_X as i8, 7))
                        .show(ui, |ui| {
                            ui.set_width((width - PAD_X * 2.0).max(100.0));
                            ui.label(egui::RichText::new(error).small().color(p.danger));
                        });
                }

                // Scope tabs
                if self.show_scope_bar(ui, &p) {
                    scope_changed = true;
                    self.focus_query = true;
                }

                theme::hairline(ui, &p);

                // Results
                let nav_moved = up || down || page_up || page_down;
                let reset_scroll = initial || query_changed || scope_changed;
                if let Some(clicked) = self.show_results(
                    ui,
                    list_max_height,
                    reset_scroll,
                    nav_moved || query_changed || scope_changed,
                    &p,
                ) {
                    action = Some(clicked);
                }

                theme::hairline(ui, &p);

                // Keyboard hints
                self.show_footer(ui, &p);
            });

        let should_close = modal.should_close()
            || ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if should_close {
            return Some(FinderAction::Cancel);
        }
        if enter
            && action.is_none()
            && let Some(item) = self.inner.selected_item()
        {
            action = Some(FinderAction::from_item(item));
        }
        action
    }

    fn show_search_header(&mut self, ui: &mut egui::Ui, p: &Palette) -> bool {
        let mut changed = false;
        let query_id = ui.make_persistent_id("quick_finder_query");

        egui::Frame::new()
            .inner_margin(Margin::symmetric(PAD_X as i8, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_min_height(theme::CONTROL_HEIGHT);
                    ui.spacing_mut().item_spacing.x = 10.0;
                    ui.label(
                        icons::rich(ui.ctx(), icons::SEARCH)
                            .size(16.0)
                            .color(p.weak),
                    );

                    let clear_width = theme::CONTROL_HEIGHT + 10.0;
                    let mut query = self.inner.query().to_owned();
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut query)
                            .id(query_id)
                            .frame(egui::Frame::NONE)
                            .font(FontId::proportional(15.0))
                            .align(egui::Align2::LEFT_CENTER)
                            .hint_text(
                                egui::RichText::new("Find files and requests")
                                    .size(15.0)
                                    .color(p.weak),
                            )
                            .desired_width((ui.available_width() - clear_width).max(80.0)),
                    );
                    if self.focus_query {
                        response.request_focus();
                        self.focus_query = false;
                    }
                    changed = response.changed();
                    self.inner.set_query(query);

                    if !self.inner.query().is_empty()
                        && theme::quiet_icon_button(
                            ui,
                            icons::X,
                            "Clear search",
                            false,
                            true,
                            true,
                            p,
                        )
                        .tip("Clear search", None)
                        .clicked()
                    {
                        self.inner.set_query(String::new());
                        self.focus_query = true;
                        changed = true;
                    }
                });
            });

        changed
    }

    /// Scope tabs with the result count on the right.
    fn show_scope_bar(&mut self, ui: &mut egui::Ui, p: &Palette) -> bool {
        let mut changed = false;
        let active = self.inner.scope();

        egui::Frame::new()
            .inner_margin(Margin::symmetric(PAD_X as i8, 2))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 16.0;
                    for (label, scope) in [
                        ("All", FinderScope::All),
                        ("Requests", FinderScope::Requests),
                        ("Files", FinderScope::Files),
                    ] {
                        if theme::tab(ui, label, active == scope, p).clicked() && active != scope {
                            self.inner.set_scope(scope);
                            changed = true;
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let shown = self.inner.matched_items().len();
                        let total = self.inner.total_matches();
                        let count = match total {
                            0 => return,
                            1 => "1 result".to_owned(),
                            _ if total > shown => format!("{shown} of {total} results"),
                            _ => format!("{total} results"),
                        };
                        ui.label(egui::RichText::new(count).size(11.0).color(p.weak));
                    });
                });
            });

        changed
    }

    fn show_results(
        &self,
        ui: &mut egui::Ui,
        max_height: f32,
        reset_scroll: bool,
        scroll_to_selected: bool,
        p: &Palette,
    ) -> Option<FinderAction> {
        let mut action = None;

        if self.inner.matched_items().len() == 0 {
            let title = if self.inner.total_files() == 0 && self.inner.total_requests() == 0 {
                "No files or requests in this workspace"
            } else {
                match self.inner.scope() {
                    FinderScope::All => "No matching files or requests",
                    FinderScope::Requests => "No matching requests",
                    FinderScope::Files => "No matching files",
                }
            };
            theme::empty_state(ui, title, None, None, p);
            ui.add_space(20.0);
            return None;
        }

        let scope = self.inner.scope();
        let has_sections = self.inner.is_query_empty()
            && scope == FinderScope::All
            && self
                .inner
                .matched_items()
                .next()
                .is_some_and(|m| m.item.is_current_file_request());

        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("quick_finder_results")
            .max_height(max_height)
            // Grow back right away after a short result list.
            .min_scrolled_height(max_height)
            .auto_shrink([false, true]);
        if reset_scroll {
            scroll = scroll.vertical_scroll_offset(0.0);
        }

        let selected = self.inner.selected_index();
        scroll.show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(Margin::same(LIST_PAD as i8))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let mut showed_workspace_header = false;
                    for (row, entry) in self.inner.matched_items().enumerate() {
                        let in_current_file = entry.item.is_current_file_request();
                        if has_sections {
                            if row == 0 {
                                section_label(ui, "Current file", p);
                            } else if !showed_workspace_header && !in_current_file {
                                ui.add_space(4.0);
                                section_label(ui, "Workspace", p);
                                showed_workspace_header = true;
                            }
                        }

                        let is_selected = row == selected;
                        let response = match entry.item {
                            FinderItem::Request(req) => paint_request_row(
                                ui,
                                req,
                                entry.highlights,
                                is_selected,
                                // The section heading already names the file.
                                !(has_sections && in_current_file),
                                p,
                            ),
                            FinderItem::File(file) => paint_file_row(
                                ui,
                                file,
                                entry.highlights,
                                is_selected,
                                // Only mixed lists need to tell files from requests.
                                scope == FinderScope::All,
                                p,
                            ),
                        };
                        if is_selected && scroll_to_selected {
                            response.scroll_to_me(Some(egui::Align::Center));
                        }
                        if response.clicked() {
                            action = Some(FinderAction::from_item(entry.item));
                        }
                    }
                });
        });

        action
    }

    fn show_footer(&self, ui: &mut egui::Ui, p: &Palette) {
        egui::Frame::new()
            .inner_margin(Margin::symmetric(PAD_X as i8, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (index, (key, label)) in [
                        ("↑↓", "Move"),
                        ("Enter", "Open"),
                        ("Tab", "Switch tab"),
                        ("Esc", "Close"),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        if index > 0 {
                            ui.add_space(12.0);
                        }
                        ui.label(egui::RichText::new(key).size(11.0).color(p.text));
                        ui.label(egui::RichText::new(label).size(11.0).color(p.weak));
                    }

                    let skipped = self.inner.skipped_files();
                    if skipped > 0 {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let label = if skipped == 1 {
                                "1 file skipped".to_owned()
                            } else {
                                format!("{skipped} files skipped")
                            };
                            ui.label(egui::RichText::new(label).size(11.0).color(p.warning))
                                .tip(
                                    ".http files that can't be read, are symlinks, or are over 8 MiB",
                                    None,
                                );
                        });
                    }
                });
            });
    }
}

fn section_label(ui: &mut egui::Ui, label: &str, p: &Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), Sense::hover());
    ui.painter().text(
        egui::pos2(rect.left() + ROW_PAD_X, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(11.0),
        p.weak,
    );
}

/// Lays out one result row left to right from both edges, on a single line.
struct RowPainter<'a> {
    ui: &'a egui::Ui,
    p: &'a Palette,
    left: f32,
    right: f32,
    center_y: f32,
}

impl RowPainter<'_> {
    /// Text whose fuzzy-matched characters are accented, truncated to `max_width`.
    fn text(
        &self,
        text: &str,
        matched: &[usize],
        font: FontId,
        color: Color32,
        max_width: f32,
    ) -> std::sync::Arc<egui::Galley> {
        let job =
            theme::highlighted_layout_job(text, matched, font, color, self.p.accent, max_width);
        self.ui.fonts_mut(|fonts| fonts.layout_job(job))
    }

    fn paint(&self, x: f32, galley: std::sync::Arc<egui::Galley>) {
        let y = self.center_y - galley.size().y / 2.0;
        self.ui
            .painter()
            .galley(egui::pos2(x, y), galley, self.p.text);
    }

    /// Paint `text` at the left edge and advance past it. Skipped when no useful width is left.
    fn push_left(&mut self, text: &str, matched: &[usize], font: FontId, color: Color32) {
        let available = self.right - self.left;
        if text.is_empty() || available < MIN_TEXT_WIDTH {
            return;
        }
        let galley = self.text(text, matched, font, color, available);
        let width = galley.size().x;
        self.paint(self.left, galley);
        self.left += width + 8.0;
    }

    /// Paint `text` against the right edge and move that edge in front of it.
    fn push_right(&mut self, text: &str, matched: &[usize], color: Color32, max_width: f32) {
        let galley = self.text(text, matched, FontId::proportional(11.0), color, max_width);
        self.right -= galley.size().x;
        self.paint(self.right, galley);
        self.right -= 12.0;
    }

    /// Fixed-width leading column so titles line up across rows.
    fn push_slot(&mut self, text: &str, color: Color32) {
        let galley = self.text(
            text,
            &[],
            FontId::proportional(11.0),
            color,
            KIND_SLOT_WIDTH,
        );
        self.paint(self.left, galley);
        self.left += KIND_SLOT_WIDTH;
    }
}

fn allocate_row(ui: &mut egui::Ui, selected: bool, p: &Palette) -> (egui::Rect, egui::Response) {
    let width = ui.available_width().max(120.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ROW_HEIGHT), Sense::click());
    theme::paint_sidebar_row_bg(ui.painter(), rect, selected, response.hovered(), p);
    (rect, response)
}

fn row_painter<'a>(ui: &'a egui::Ui, rect: egui::Rect, p: &'a Palette) -> RowPainter<'a> {
    RowPainter {
        ui,
        p,
        left: rect.left() + ROW_PAD_X,
        right: rect.right() - ROW_PAD_X,
        center_y: rect.center().y,
    }
}

fn paint_request_row(
    ui: &mut egui::Ui,
    req: &RequestEntry,
    highlights: &MatchHighlights,
    selected: bool,
    show_path: bool,
    p: &Palette,
) -> egui::Response {
    let (rect, response) = allocate_row(ui, selected, p);
    let mut row = row_painter(ui, rect, p);

    match req.method.as_deref() {
        Some(method) => row.push_slot(method, theme::method_color(method, p)),
        None => row.push_slot("ERR", p.danger),
    }
    if show_path {
        row.push_right(
            &req.posix_path,
            &highlights.posix_path,
            p.weak,
            (rect.width() * 0.34).clamp(70.0, 220.0),
        );
    }
    row.push_left(
        &req.name,
        &highlights.name,
        FontId::proportional(13.0),
        p.text,
    );
    // The id is only useful here as the reason a row matched.
    if let Some(id) = req.request_id.as_deref()
        && !highlights.request_id.is_empty()
    {
        let matched: Vec<usize> = highlights.request_id.iter().map(|&i| i + 1).collect();
        row.push_left(
            &format!("@{id}"),
            &matched,
            FontId::proportional(11.0),
            p.weak,
        );
    }
    match req.url.as_deref() {
        Some(url) => {
            let (url, matched) = visible_url(url, &highlights.url);
            row.push_left(url, &matched, FontId::monospace(11.0), p.weak);
        }
        None => row.push_left("Invalid request", &[], FontId::proportional(11.0), p.danger),
    }

    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, &req.name)
    });
    response
}

/// The URL as cards show it, with match positions shifted to fit. Keeps the leading
/// placeholder when the query matched inside it, so the match stays visible.
fn visible_url<'a>(url: &'a str, matched: &[usize]) -> (&'a str, Vec<usize>) {
    let path = theme::display_path(url);
    let hidden = url[..url.len() - path.len()].chars().count();
    if matched.iter().any(|&index| index < hidden) {
        return (url, matched.to_vec());
    }
    (path, matched.iter().map(|&index| index - hidden).collect())
}

fn paint_file_row(
    ui: &mut egui::Ui,
    file: &FileEntry,
    highlights: &MatchHighlights,
    selected: bool,
    show_kind: bool,
    p: &Palette,
) -> egui::Response {
    let (rect, response) = allocate_row(ui, selected, p);
    let mut row = row_painter(ui, rect, p);

    if show_kind {
        row.push_slot("File", p.weak);
    }
    if file.is_active_env {
        row.push_right("Active environment", &[], p.success, 160.0);
    } else if file.is_open {
        row.push_right("Open", &[], p.weak, 160.0);
    } else if let Some(count) = file.request_count {
        let label = if count == 1 {
            "1 request".to_owned()
        } else {
            format!("{count} requests")
        };
        row.push_right(&label, &[], p.weak, 160.0);
    }
    row.push_left(
        &file.file_name,
        &highlights.file_name,
        FontId::proportional(13.0),
        p.text,
    );
    row.push_left(
        &file.parent_dir,
        &highlights.parent_dir,
        FontId::proportional(11.0),
        p.weak,
    );

    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            selected,
            &file.posix_path,
        )
    });
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqdeck_core::finder::{IndexedRequest, RequestIndexSnapshot};

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::RawInput {
        egui::RawInput {
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn modal_keyboard_enter_and_escape_are_tested_without_native_window() {
        let ctx = egui::Context::default();
        let inner = WorkspaceFinder::from_snapshot(
            &["users.http", "auth/login.http", "env/dev.env", "users.http"].map(PathBuf::from),
            RequestIndexSnapshot::default(),
            None,
            None,
        );
        let mut finder = QuickFinder::new(inner);
        ctx.run_ui(egui::RawInput::default(), |ui| {
            finder.show(ui.ctx());
        })
        .textures_delta
        .clear();
        for (key, expected) in [
            (
                egui::Key::Enter,
                FinderAction::OpenFile(PathBuf::from("auth/login.http")),
            ),
            (egui::Key::Escape, FinderAction::Cancel),
        ] {
            ctx.run_ui(key_event(key, egui::Modifiers::NONE), |ui| {
                assert_eq!(finder.show(ui.ctx()).as_ref(), Some(&expected));
            })
            .textures_delta
            .clear();
        }
    }

    #[test]
    fn tab_cycles_scope_and_enter_opens_selected_request() {
        let ctx = egui::Context::default();
        let mut snapshot = RequestIndexSnapshot::default();
        snapshot.requests.push(IndexedRequest {
            path: PathBuf::from("auth/login.http"),
            posix_path: "auth/login.http".into(),
            block_index: 1,
            line: 6,
            name: "Refresh token".into(),
            request_id: Some("refresh".into()),
            method: Some("POST".into()),
            url: Some("{{baseUrl}}/auth/refresh".into()),
        });
        snapshot
            .http_request_counts
            .insert(PathBuf::from("auth/login.http"), 1);

        let inner = WorkspaceFinder::from_snapshot(
            &[PathBuf::from("auth/login.http")],
            snapshot,
            None,
            None,
        );
        let mut finder = QuickFinder::new(inner);
        assert_eq!(finder.scope(), FinderScope::All);

        // Tab -> Requests scope
        ctx.run_ui(key_event(egui::Key::Tab, egui::Modifiers::NONE), |ui| {
            assert_eq!(finder.show(ui.ctx()), None);
        })
        .textures_delta
        .clear();
        assert_eq!(finder.scope(), FinderScope::Requests);

        // Enter opens the selected request with its metadata
        ctx.run_ui(key_event(egui::Key::Enter, egui::Modifiers::NONE), |ui| {
            assert_eq!(
                finder.show(ui.ctx()),
                Some(FinderAction::OpenRequest(RequestTarget {
                    path: PathBuf::from("auth/login.http"),
                    block_index: 1,
                    line: 6,
                    name: "Refresh token".into(),
                    request_id: Some("refresh".into()),
                    method: Some("POST".into()),
                    url: Some("{{baseUrl}}/auth/refresh".into()),
                }))
            );
        })
        .textures_delta
        .clear();

        // Shift+Tab cycles back to All
        ctx.run_ui(key_event(egui::Key::Tab, egui::Modifiers::SHIFT), |ui| {
            assert_eq!(finder.show(ui.ctx()), None);
        })
        .textures_delta
        .clear();
        assert_eq!(finder.scope(), FinderScope::All);
    }

    #[test]
    fn visible_url_hides_the_base_placeholder_unless_it_matched() {
        let url = "{{baseUrl}}/users";
        assert_eq!(visible_url(url, &[]), ("/users", vec![]));
        assert_eq!(visible_url(url, &[12, 13]), ("/users", vec![1, 2]));
        assert_eq!(visible_url(url, &[2, 12]), (url, vec![2, 12]));
        assert_eq!(
            visible_url("https://a.test/x", &[8]),
            ("https://a.test/x", vec![8])
        );
    }
}
