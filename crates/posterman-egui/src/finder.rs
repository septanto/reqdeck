use crate::{
    icons,
    theme::{self, Palette},
};
use eframe::egui::{self, Color32, CornerRadius, FontId, Margin, Sense, Stroke, Vec2};
use posterman_core::finder::{
    FileEntry, FinderItem, FinderMatch, FinderScope, MatchHighlights, RequestEntry, WorkspaceFinder,
};
use std::{
    ops::{Deref, DerefMut},
    path::PathBuf,
};

const PALETTE_MAX_WIDTH: f32 = 620.0;
const PALETTE_MIN_WIDTH: f32 = 320.0;
const REQUEST_ROW_HEIGHT: f32 = 46.0;
const FILE_ROW_HEIGHT: f32 = 34.0;
const METHOD_PILL_WIDTH: f32 = 52.0;
const PAGE_JUMP_ROWS: isize = 8;

#[derive(Debug, PartialEq, Eq)]
pub enum FinderAction {
    OpenFile(PathBuf),
    OpenRequest {
        path: PathBuf,
        block_index: usize,
        request_id: Option<String>,
        name: String,
    },
    Cancel,
}

impl FinderAction {
    pub(crate) fn from_item(item: &FinderItem) -> Self {
        match item {
            FinderItem::File(file) => Self::OpenFile(file.path.clone()),
            FinderItem::Request(req) => Self::OpenRequest {
                path: req.path.clone(),
                block_index: req.block_index,
                request_id: req.request_id.clone(),
                name: req.name.clone(),
            },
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
            .corner_radius(12)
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

                // Zone 1: Integrated search input header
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
                        .inner_margin(Margin::symmetric(14, 7))
                        .show(ui, |ui| {
                            ui.set_width((width - 28.0).max(100.0));
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    icons::rich(ui.ctx(), icons::ALERT_CIRCLE)
                                        .size(13.0)
                                        .color(p.danger),
                                );
                                ui.label(egui::RichText::new(error).small().color(p.danger));
                            });
                        });
                }

                theme::hairline(ui, &p);

                // Zone 2: Scope filter bar
                if self.show_scope_bar(ui, &p) {
                    scope_changed = true;
                    self.focus_query = true;
                }

                theme::hairline(ui, &p);

                // Zone 3: Results list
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

                // Zone 4: Compact keyboard + count footer
                self.show_footer(ui, width, &p);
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
        let focused = ui.ctx().memory(|m| m.has_focus(query_id));

        egui::Frame::new()
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.label(
                        icons::rich(ui.ctx(), icons::SEARCH)
                            .size(15.0)
                            .color(if focused { p.accent } else { p.weak }),
                    );

                    let has_query = !self.inner.query().is_empty();
                    let right_reserve = if has_query { 62.0 } else { 36.0 };
                    let edit_w = (ui.available_width() - right_reserve).max(80.0);

                    let mut query = self.inner.query().to_owned();
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut query)
                            .id(query_id)
                            .frame(egui::Frame::NONE)
                            .font(FontId::proportional(14.5))
                            .hint_text(
                                egui::RichText::new("Search files and requests…").color(p.weak),
                            )
                            .desired_width(edit_w),
                    );
                    if self.focus_query {
                        response.request_focus();
                        self.focus_query = false;
                    }
                    if response.changed() {
                        changed = true;
                    }
                    self.inner.set_query(query);

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        theme::kbd_chip(ui, "Esc", p);
                        if has_query {
                            let clear = theme::danger_icon_button(
                                ui,
                                icons::X,
                                "Clear search",
                                Vec2::splat(20.0),
                                p,
                            )
                            .on_hover_text("Clear search");
                            if clear.clicked() {
                                self.inner.set_query(String::new());
                                self.focus_query = true;
                                changed = true;
                            }
                        }
                    });
                });
            });

        changed
    }

    fn show_scope_bar(&mut self, ui: &mut egui::Ui, p: &Palette) -> bool {
        let mut changed = false;
        let active = self.inner.scope();
        let req_count = self.inner.total_requests();
        let file_count = self.inner.total_files();

        egui::Frame::new()
            .inner_margin(Margin::symmetric(12, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if scope_tab(ui, "All", None, active == FinderScope::All, p).clicked()
                        && active != FinderScope::All
                    {
                        self.inner.set_scope(FinderScope::All);
                        changed = true;
                    }
                    if scope_tab(
                        ui,
                        "Requests",
                        Some(req_count),
                        active == FinderScope::Requests,
                        p,
                    )
                    .clicked()
                        && active != FinderScope::Requests
                    {
                        self.inner.set_scope(FinderScope::Requests);
                        changed = true;
                    }
                    if scope_tab(
                        ui,
                        "Files",
                        Some(file_count),
                        active == FinderScope::Files,
                        p,
                    )
                    .clicked()
                        && active != FinderScope::Files
                    {
                        self.inner.set_scope(FinderScope::Files);
                        changed = true;
                    }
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
        let match_count = self.inner.matched_items().len();

        if match_count == 0 {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(16, 28))
                .show(ui, |ui| {
                    let message =
                        if self.inner.total_files() == 0 && self.inner.total_requests() == 0 {
                            "No visible files or requests in this workspace."
                        } else {
                            match self.inner.scope() {
                                FinderScope::All => "No matching files or requests.",
                                FinderScope::Requests => "No matching requests.",
                                FinderScope::Files => "No matching files.",
                            }
                        };
                    ui.vertical_centered(|ui| {
                        ui.label(
                            icons::rich(ui.ctx(), icons::SEARCH)
                                .size(18.0)
                                .color(p.tint(p.weak, 150)),
                        );
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new(message).color(p.weak));
                    });
                });
            return None;
        }

        let show_empty_sections =
            self.inner.is_query_empty() && self.inner.scope() == FinderScope::All;
        let has_current_file_requests = show_empty_sections
            && self
                .inner
                .matched_items()
                .next()
                .is_some_and(|m| m.item.is_current_file_request());

        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("quick_finder_results")
            .max_height(max_height)
            .auto_shrink([false, true]);
        if reset_scroll {
            scroll = scroll.vertical_scroll_offset(0.0);
        }

        let selected = self.inner.selected_index();
        scroll.show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let mut showed_workspace_header = false;
                    for (row, entry) in self.inner.matched_items().enumerate() {
                        if has_current_file_requests {
                            if row == 0 {
                                section_label(ui, "CURRENT FILE", p);
                            } else if !showed_workspace_header
                                && !entry.item.is_current_file_request()
                            {
                                ui.add_space(4.0);
                                section_label(ui, "WORKSPACE", p);
                                showed_workspace_header = true;
                            }
                        }

                        let is_selected = row == selected;
                        let response = paint_result_row(ui, entry, is_selected, p);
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

    fn show_footer(&self, ui: &mut egui::Ui, width: f32, p: &Palette) {
        let shown = self.inner.matched_items().len();
        let total = self.inner.total_matches();
        let skipped = self.inner.skipped_files();

        egui::Frame::new()
            .fill(p.panel)
            .corner_radius(CornerRadius {
                nw: 0,
                ne: 0,
                sw: 12,
                se: 12,
            })
            .inner_margin(Margin::symmetric(12, 7))
            .show(ui, |ui| {
                ui.set_width((width - 24.0).max(100.0));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    footer_hint(ui, "↑↓", "navigate", p);
                    ui.add_space(4.0);
                    footer_hint(ui, "↵", "open", p);
                    ui.add_space(4.0);
                    footer_hint(ui, "Tab", "scope", p);
                    ui.add_space(4.0);
                    footer_hint(ui, "Esc", "close", p);

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let count_text = if total > shown {
                            format!("{shown} of {total} matches")
                        } else if shown == 1 {
                            "1 result".to_owned()
                        } else {
                            format!("{shown} results")
                        };
                        ui.label(egui::RichText::new(count_text).small().color(p.weak));

                        if skipped > 0 {
                            let tip = format!(
                                "{skipped} .http {} skipped (unreadable, symlink, or > 8 MiB)",
                                if skipped == 1 { "file" } else { "files" }
                            );
                            ui.label(
                                icons::rich(ui.ctx(), icons::ALERT_CIRCLE)
                                    .size(12.0)
                                    .color(p.warning),
                            )
                            .on_hover_text(tip);
                        }
                    });
                });
            });
    }
}

fn scope_tab(
    ui: &mut egui::Ui,
    label: &str,
    count: Option<usize>,
    active: bool,
    p: &Palette,
) -> egui::Response {
    let text_font = FontId::proportional(11.5);
    let count_font = FontId::monospace(10.0);
    let text_g = theme::galley(ui, label, &text_font, Color32::PLACEHOLDER);
    let count_text = count.map(|n| n.to_string());
    let count_g = count_text
        .as_deref()
        .map(|s| theme::galley(ui, s, &count_font, Color32::PLACEHOLDER));

    let pad_x = 9.0;
    let pad_y = 3.5;
    let inner_gap = if count_g.is_some() { 5.0 } else { 0.0 };
    let count_w = count_g.as_ref().map_or(0.0, |g| g.size().x);
    let h = text_g.size().y.max(14.0) + pad_y * 2.0;
    let w = pad_x * 2.0 + text_g.size().x + inner_gap + count_w;

    let (rect, response) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let hovered = response.hovered();

    let (bg, border, fg, count_fg) = if active {
        (
            p.pill_bg(p.accent),
            Some(p.tint(p.accent, if p.dark { 100 } else { 85 })),
            p.accent,
            p.tint(p.accent, 210),
        )
    } else if hovered {
        (p.hover_bg(), None, p.text, p.weak)
    } else {
        (Color32::TRANSPARENT, None, p.weak, p.tint(p.weak, 170))
    };

    let corner = CornerRadius::same(6);
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, corner, bg);
    }
    if let Some(stroke_color) = border {
        ui.painter().rect_stroke(
            rect,
            corner,
            Stroke::new(1.0, stroke_color),
            egui::StrokeKind::Inside,
        );
    }
    theme::paint_focus_ring(ui.painter(), rect, corner, &response, p);

    let cy = rect.center().y;
    let mut x = rect.left() + pad_x;
    let text_w = text_g.size().x;
    let text_h = text_g.size().y;
    ui.painter()
        .galley(egui::pos2(x, cy - text_h / 2.0), text_g, fg);
    x += text_w + inner_gap;
    if let Some(cg) = count_g {
        let ch = cg.size().y;
        ui.painter()
            .galley(egui::pos2(x, cy - ch / 2.0), cg, count_fg);
    }

    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, label)
    });
    response
}

fn section_label(ui: &mut egui::Ui, label: &str, p: &Palette) {
    egui::Frame::new()
        .inner_margin(Margin {
            left: 8,
            right: 8,
            top: 2,
            bottom: 3,
        })
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(label)
                    .size(10.0)
                    .strong()
                    .color(p.tint(p.weak, 190)),
            );
        });
}

fn footer_hint(ui: &mut egui::Ui, key: &str, label: &str, p: &Palette) {
    theme::kbd_chip(ui, key, p);
    ui.label(egui::RichText::new(label).small().color(p.weak));
}

fn paint_result_row(
    ui: &mut egui::Ui,
    entry: FinderMatch<'_>,
    selected: bool,
    p: &Palette,
) -> egui::Response {
    match entry.item {
        FinderItem::Request(req) => paint_request_row(ui, req, entry.highlights, selected, p),
        FinderItem::File(file) => paint_file_row(ui, file, entry.highlights, selected, p),
    }
}

fn paint_request_row(
    ui: &mut egui::Ui,
    req: &RequestEntry,
    highlights: &MatchHighlights,
    selected: bool,
    p: &Palette,
) -> egui::Response {
    let width = ui.available_width().max(120.0);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, REQUEST_ROW_HEIGHT), Sense::click());
    let hovered = response.hovered();
    theme::paint_sidebar_row_bg(ui.painter(), rect, selected, hovered, p);

    let hi_bg = p.adaptive_tint(p.accent, 34, 24);
    let painter = ui.painter();

    // Left column: fixed-width HTTP method pill
    let (method_label, method_color) = match req.method.as_deref() {
        Some(m) => (m, theme::method_color(m, p)),
        None => ("ERR", p.danger),
    };
    let pill_font = FontId::monospace(10.0);
    let pill_g = theme::galley(ui, method_label, &pill_font, method_color);
    let pill_h = (pill_g.size().y + 5.0).max(18.0);
    let pill_w = (pill_g.size().x + 10.0).max(METHOD_PILL_WIDTH);
    let pill_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + 10.0, rect.center().y - pill_h / 2.0),
        Vec2::new(pill_w, pill_h),
    );
    painter.rect_filled(pill_rect, CornerRadius::same(5), p.pill_bg(method_color));
    painter.galley(
        pill_rect.center() - pill_g.size() / 2.0,
        pill_g,
        method_color,
    );

    // Right column: workspace-relative POSIX path (capped at ~34% of row width)
    let path_font = FontId::proportional(11.0);
    let path_max_w = (width * 0.34).clamp(70.0, 210.0);
    let path_job = theme::highlighted_layout_job(
        &req.posix_path,
        &highlights.posix_path,
        path_font,
        p.weak,
        p.accent,
        hi_bg,
        path_max_w,
    );
    let path_g = ui.fonts_mut(|f| f.layout_job(path_job));
    let path_w = path_g.size().x;
    let path_x = rect.right() - 10.0 - path_w;

    // Middle column bounds
    let mid_left = pill_rect.right() + 10.0;
    let line1_max_w = (path_x - 10.0 - mid_left).max(40.0);
    let line2_max_w = (rect.right() - 10.0 - mid_left).max(40.0);

    let line1_cy = rect.top() + 15.0;
    let line2_cy = rect.bottom() - 13.0;

    // Paint right-aligned path aligned with line 1
    painter.galley(
        egui::pos2(path_x, line1_cy - path_g.size().y / 2.0),
        path_g,
        p.weak,
    );

    // Optional @request_id chip after title on line 1
    let id_chip = req.request_id.as_deref().map(|id| {
        let id_text = format!("@{id}");
        let shifted: Vec<usize> = highlights.request_id.iter().map(|&i| i + 1).collect();
        let chip_font = FontId::monospace(10.0);
        let job = theme::highlighted_layout_job(
            &id_text, &shifted, chip_font, p.weak, p.accent, hi_bg, 130.0,
        );
        let g = ui.fonts_mut(|f| f.layout_job(job));
        let size = g.size() + Vec2::new(8.0, 3.0);
        (g, size)
    });
    let id_reserve = id_chip.as_ref().map_or(0.0, |(_, size)| size.x + 6.0);
    let title_max_w = (line1_max_w - id_reserve).max(40.0);

    // Line 1: Request title
    let title_font = FontId::proportional(13.0);
    let title_job = theme::highlighted_layout_job(
        &req.name,
        &highlights.name,
        title_font,
        p.text,
        p.accent,
        hi_bg,
        title_max_w,
    );
    let title_g = ui.fonts_mut(|f| f.layout_job(title_job));
    let title_w = title_g.size().x;
    painter.galley(
        egui::pos2(mid_left, line1_cy - title_g.size().y / 2.0),
        title_g,
        p.text,
    );

    if let Some((chip_g, chip_size)) = id_chip {
        let chip_x = mid_left + title_w + 6.0;
        if chip_x + chip_size.x <= path_x - 6.0 {
            let chip_rect = egui::Rect::from_min_size(
                egui::pos2(chip_x, line1_cy - chip_size.y / 2.0),
                chip_size,
            );
            painter.rect_filled(chip_rect, CornerRadius::same(4), p.subtle_pill_bg());
            painter.galley(chip_rect.center() - chip_g.size() / 2.0, chip_g, p.weak);
        }
    }

    // Line 2: Raw URL (never expanded) or malformed fallback
    let url_font = FontId::monospace(11.0);
    let (url_text, url_color, url_hi) = match req.url.as_deref() {
        Some(url) => (url, p.weak, highlights.url.as_slice()),
        None => ("Invalid request block", p.tint(p.danger, 190), &[][..]),
    };
    let url_job = theme::highlighted_layout_job(
        url_text,
        url_hi,
        url_font,
        url_color,
        p.accent,
        hi_bg,
        line2_max_w,
    );
    let url_g = ui.fonts_mut(|f| f.layout_job(url_job));
    painter.galley(
        egui::pos2(mid_left, line2_cy - url_g.size().y / 2.0),
        url_g,
        url_color,
    );

    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, &req.name)
    });
    response
}

fn paint_file_row(
    ui: &mut egui::Ui,
    file: &FileEntry,
    highlights: &MatchHighlights,
    selected: bool,
    p: &Palette,
) -> egui::Response {
    let width = ui.available_width().max(120.0);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, FILE_ROW_HEIGHT), Sense::click());
    let hovered = response.hovered();
    theme::paint_sidebar_row_bg(ui.painter(), rect, selected, hovered, p);

    let hi_bg = p.adaptive_tint(p.accent, 34, 24);
    let painter = ui.painter();
    let cy = rect.center().y;

    // Left column: file icon aligned cleanly
    let (icon_glyph, icon_color) = theme::file_icon(&file.path, file.is_active_env, p);
    let icon_font = icons::font(ui.ctx(), 14.0);
    let icon_g = theme::galley(ui, icon_glyph, &icon_font, icon_color);
    let icon_center_x = rect.left() + 20.0;
    painter.galley(
        egui::pos2(
            icon_center_x - icon_g.size().x / 2.0,
            cy - icon_g.size().y / 2.0,
        ),
        icon_g,
        icon_color,
    );

    // Optional right-aligned metadata badge
    let badge: Option<(String, Color32, Color32)> = if file.is_active_env {
        Some(("active env".into(), p.success, p.pill_bg(p.success)))
    } else if file.is_open {
        Some(("open".into(), p.accent, p.pill_bg(p.accent)))
    } else {
        file.request_count.map(|n| {
            let label = if n == 1 {
                "1 req".to_owned()
            } else {
                format!("{n} reqs")
            };
            (label, p.weak, p.subtle_pill_bg())
        })
    };

    let mut right_edge = rect.right() - 10.0;
    if let Some((badge_text, fg, bg)) = badge {
        let badge_font = FontId::proportional(10.5);
        let badge_g = theme::galley(ui, &badge_text, &badge_font, fg);
        let badge_size = badge_g.size() + Vec2::new(10.0, 4.0);
        let badge_rect = egui::Rect::from_min_size(
            egui::pos2(right_edge - badge_size.x, cy - badge_size.y / 2.0),
            badge_size,
        );
        painter.rect_filled(badge_rect, CornerRadius::same(5), bg);
        painter.galley(badge_rect.center() - badge_g.size() / 2.0, badge_g, fg);
        right_edge = badge_rect.left() - 8.0;
    }

    // Middle column: filename + muted POSIX parent dir
    let mid_left = rect.left() + 36.0;
    let mid_max_w = (right_edge - mid_left).max(40.0);

    let name_font = FontId::proportional(13.0);
    let name_job = theme::highlighted_layout_job(
        &file.file_name,
        &highlights.file_name,
        name_font,
        p.text,
        p.accent,
        hi_bg,
        mid_max_w,
    );
    let name_g = ui.fonts_mut(|f| f.layout_job(name_job));
    let name_w = name_g.size().x;
    painter.galley(
        egui::pos2(mid_left, cy - name_g.size().y / 2.0),
        name_g,
        p.text,
    );

    if !file.parent_dir.is_empty() {
        let dir_left = mid_left + name_w + 8.0;
        let dir_max_w = right_edge - dir_left;
        if dir_max_w > 24.0 {
            let dir_font = FontId::proportional(11.5);
            let dir_job = theme::highlighted_layout_job(
                &file.parent_dir,
                &highlights.parent_dir,
                dir_font,
                p.weak,
                p.accent,
                hi_bg,
                dir_max_w,
            );
            let dir_g = ui.fonts_mut(|f| f.layout_job(dir_job));
            painter.galley(
                egui::pos2(dir_left, cy - dir_g.size().y / 2.0),
                dir_g,
                p.weak,
            );
        }
    }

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
    use posterman_core::finder::{IndexedRequest, RequestIndexSnapshot};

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
                Some(FinderAction::OpenRequest {
                    path: PathBuf::from("auth/login.http"),
                    block_index: 1,
                    request_id: Some("refresh".into()),
                    name: "Refresh token".into(),
                })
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
}
