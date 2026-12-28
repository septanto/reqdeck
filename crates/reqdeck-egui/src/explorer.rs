use crate::{
    icons,
    theme::{self, Palette},
};
use eframe::egui::{self, Color32, CornerRadius, FontId, Sense, Stroke, Vec2};
use reqdeck_core::{
    explorer::{self, Entry, FileTypeCounts, FileTypeFilter},
    fs_safe::PathMutation,
};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Open(PathBuf),
    Create(PathBuf),
    CreateDir(PathBuf),
    Rename(PathBuf),
    RenameDir(PathBuf),
    Delete(PathBuf),
    DeleteDir(PathBuf),
}

const ROW_HEIGHT: f32 = 23.0;
const ROW_GAP: f32 = 1.0;
const INDENT: f32 = 14.0;
const CHEVRON_SLOT: f32 = 14.0;
const ICON_SLOT: f32 = 16.0;

struct FlatExplorerRow {
    path: PathBuf,
    name: String,
    depth: usize,
    is_directory: bool,
    expanded: bool,
}

#[derive(Default)]
pub struct ExplorerState {
    collapsed: HashSet<PathBuf>,
    collapsed_rev: u64,
    pub filter_query: String,
    pub type_filter: FileTypeFilter,
    focus_filter: bool,
    cached_dirs_rev: Option<u64>,
    cached_dirs: Vec<PathBuf>,
    cached_counts_key: Option<(u64, String)>,
    cached_counts: FileTypeCounts,
    cached_rows_key: Option<(u64, u64, String, FileTypeFilter)>,
    cached_rows: Vec<FlatExplorerRow>,
    cached_visible_files: usize,
}

impl ExplorerState {
    pub fn reset(&mut self) {
        self.collapsed.clear();
        self.collapsed_rev = self.collapsed_rev.wrapping_add(1);
        self.filter_query.clear();
        self.type_filter = FileTypeFilter::All;
        self.focus_filter = false;
        self.cached_dirs_rev = None;
        self.cached_dirs.clear();
        self.cached_counts_key = None;
        self.cached_counts = FileTypeCounts::default();
        self.cached_rows_key = None;
        self.cached_rows.clear();
        self.cached_visible_files = 0;
    }

    #[cfg(test)]
    pub fn counts(&self) -> FileTypeCounts {
        self.cached_counts
    }

    pub fn set_collapsed(&mut self, path: PathBuf, collapsed: bool) {
        let changed = if collapsed {
            self.collapsed.insert(path)
        } else {
            self.collapsed.remove(&path)
        };
        if changed {
            self.collapsed_rev = self.collapsed_rev.wrapping_add(1);
        }
    }

    fn collapse_all_cached(&mut self) {
        self.collapsed.clear();
        self.collapsed.extend(self.cached_dirs.iter().cloned());
        self.collapsed_rev = self.collapsed_rev.wrapping_add(1);
    }

    pub fn expand_all(&mut self) {
        if !self.collapsed.is_empty() {
            self.collapsed.clear();
            self.collapsed_rev = self.collapsed_rev.wrapping_add(1);
        }
    }

    pub fn apply_path_mutation(&mut self, mutation: PathMutation<'_>) {
        if mutation.is_noop() {
            return;
        }
        match mutation {
            PathMutation::DirRenamed { .. } => {
                let mut changed = false;
                let updated: HashSet<PathBuf> = self
                    .collapsed
                    .drain()
                    .map(|path| match mutation.rewrite(&path) {
                        Some(next) => {
                            changed = true;
                            next
                        }
                        None => path,
                    })
                    .collect();
                self.collapsed = updated;
                if changed {
                    self.collapsed_rev = self.collapsed_rev.wrapping_add(1);
                }
            }
            PathMutation::DirDeleted(_) => {
                let before = self.collapsed.len();
                self.collapsed
                    .retain(|path| !mutation.matches_deleted(path));
                if self.collapsed.len() != before {
                    self.collapsed_rev = self.collapsed_rev.wrapping_add(1);
                }
            }
            PathMutation::FileRenamed { .. } | PathMutation::FileDeleted(_) => {}
        }
    }

    fn ensure_dirs(&mut self, entries: &[Entry], tree_rev: u64) {
        if self.cached_dirs_rev != Some(tree_rev) {
            self.cached_dirs = explorer::directory_paths(entries);
            self.cached_dirs_rev = Some(tree_rev);
        }
    }

    fn ensure_rows(&mut self, entries: &[Entry], tree_rev: u64) {
        let query_active = !self.filter_query.trim().is_empty();
        let type_active = self.type_filter != FileTypeFilter::All;
        let force_expanded = query_active || type_active;
        let effective_collapsed_rev = if force_expanded {
            0
        } else {
            self.collapsed_rev
        };
        let counts_stale = self
            .cached_counts_key
            .as_ref()
            .is_none_or(|(t, q)| *t != tree_rev || q != &self.filter_query);
        let rows_stale = self.cached_rows_key.as_ref().is_none_or(|(t, c, q, f)| {
            *t != tree_rev
                || *c != effective_collapsed_rev
                || q != &self.filter_query
                || *f != self.type_filter
        });
        if !counts_stale && !rows_stale {
            return;
        }
        let search_owned = query_active.then(|| explorer::filter_tree(entries, &self.filter_query));
        let search_slice = search_owned.as_deref().unwrap_or(entries);
        if counts_stale {
            self.cached_counts = explorer::count_file_types(search_slice);
            self.cached_counts_key = Some((tree_rev, self.filter_query.clone()));
        }
        if rows_stale {
            self.cached_rows.clear();
            if type_active {
                let typed = explorer::filter_tree_by_type(search_slice, self.type_filter);
                flatten_entries(&typed, 0, true, &self.collapsed, &mut self.cached_rows);
            } else {
                flatten_entries(
                    search_slice,
                    0,
                    query_active,
                    &self.collapsed,
                    &mut self.cached_rows,
                );
            }
            self.cached_visible_files = self
                .cached_rows
                .iter()
                .filter(|row| !row.is_directory)
                .count();
            self.cached_rows_key = Some((
                tree_rev,
                effective_collapsed_rev,
                self.filter_query.clone(),
                self.type_filter,
            ));
        }
    }
}

fn flatten_entries(
    entries: &[Entry],
    depth: usize,
    force_expanded: bool,
    collapsed: &HashSet<PathBuf>,
    out: &mut Vec<FlatExplorerRow>,
) {
    for entry in entries {
        let name = entry
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if entry.is_directory {
            let expanded = force_expanded || !collapsed.contains(&entry.path);
            out.push(FlatExplorerRow {
                path: entry.path.clone(),
                name,
                depth,
                is_directory: true,
                expanded,
            });
            if expanded {
                flatten_entries(&entry.children, depth + 1, force_expanded, collapsed, out);
            }
        } else {
            out.push(FlatExplorerRow {
                path: entry.path.clone(),
                name,
                depth,
                is_directory: false,
                expanded: false,
            });
        }
    }
}

pub struct ExplorerContext<'a> {
    pub has_workspace: bool,
    pub entries: &'a [Entry],
    pub tree_revision: u64,
    pub selected: Option<&'a Path>,
    pub selected_dirty: bool,
    pub selected_env: Option<&'a Path>,
    pub environments: &'a [PathBuf],
}

pub enum ExplorerUiAction {
    Core(Action),
    Refresh,
    OpenWorkspace,
    SelectEnvironment(Option<PathBuf>),
}

pub fn show_panel(
    ui: &mut egui::Ui,
    state: &mut ExplorerState,
    ctx: &ExplorerContext<'_>,
) -> Option<ExplorerUiAction> {
    let p = Palette::of(ui.ctx());
    let mut action = None;

    state.ensure_dirs(ctx.entries, ctx.tree_revision);
    state.ensure_rows(ctx.entries, ctx.tree_revision);
    let has_dirs = !state.cached_dirs.is_empty();
    let all_collapsed = has_dirs
        && state
            .cached_dirs
            .iter()
            .all(|dir| state.collapsed.contains(dir));

    let mut needs_repaint = false;
    if ctx.has_workspace {
        // Row 1: always-visible search bar + burger actions menu.
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let menu_btn_w = 26.0;
            let search_w = (ui.available_width() - menu_btn_w - 4.0).max(108.0);
            let input_id = ui.make_persistent_id("explorer_filter_input");
            let focus = std::mem::take(&mut state.focus_filter);
            let query_non_empty = !state.filter_query.trim().is_empty();
            let count_text = state.cached_visible_files.to_string();
            let badge =
                query_non_empty.then_some((count_text.as_str(), p.weak, p.subtle_pill_bg()));
            let res = theme::inline_filter_bar(
                ui,
                &mut state.filter_query,
                theme::FilterBarConfig {
                    id: input_id,
                    hint: "Search files…",
                    badge,
                    clear_label: "Clear search",
                    request_focus: focus,
                    dismissible: false,
                    width: Some(search_w),
                },
                &p,
            );
            needs_repaint |= res.changed;

            let force_expanded =
                !state.filter_query.trim().is_empty() || state.type_filter != FileTypeFilter::All;
            let menu_popup_id = ui.make_persistent_id("explorer_actions_menu");
            let menu_open = egui::Popup::is_id_open(ui.ctx(), menu_popup_id);
            let menu_btn =
                explorer_menu_button(ui, menu_open, &p).on_hover_text("Explorer actions");
            egui::Popup::menu(&menu_btn)
                .id(menu_popup_id)
                .align(egui::RectAlign::BOTTOM_END)
                .gap(6.0)
                .width(196.0)
                .frame(theme::dropdown_frame(&p))
                .show(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 2.0);
                    if theme::dropdown_item(ui, icons::FILE_PLUS, "New file…", None, true, None, &p)
                        .on_hover_text("New file in workspace root")
                        .clicked()
                    {
                        action = Some(ExplorerUiAction::Core(Action::Create(PathBuf::new())));
                        ui.close();
                    }
                    if theme::dropdown_item(
                        ui,
                        icons::FOLDER_PLUS,
                        "New folder…",
                        None,
                        true,
                        None,
                        &p,
                    )
                    .on_hover_text("New folder in workspace root")
                    .clicked()
                    {
                        action = Some(ExplorerUiAction::Core(Action::CreateDir(PathBuf::new())));
                        ui.close();
                    }
                    theme::dropdown_divider(ui, &p);
                    let (collapse_icon, collapse_label) = if all_collapsed {
                        (icons::CHEVRONS_UP_DOWN, "Expand all folders")
                    } else {
                        (icons::CHEVRONS_DOWN_UP, "Collapse all folders")
                    };
                    if theme::dropdown_item(
                        ui,
                        collapse_icon,
                        collapse_label,
                        None,
                        has_dirs && !force_expanded,
                        None,
                        &p,
                    )
                    .clicked()
                    {
                        if all_collapsed {
                            state.expand_all();
                        } else {
                            state.collapse_all_cached();
                        }
                        ui.close();
                    }
                    theme::dropdown_divider(ui, &p);
                    if theme::dropdown_item(ui, icons::REFRESH_CW, "Refresh", None, true, None, &p)
                        .on_hover_text("Reload workspace tree from disk")
                        .clicked()
                    {
                        action = Some(ExplorerUiAction::Refresh);
                        ui.close();
                    }
                });
        });

        // Recompute counts if search query changed this frame before painting chips.
        state.ensure_rows(ctx.entries, ctx.tree_revision);

        // Row 2: responsive single-row file-type filter chips with dynamic search-matched counts.
        ui.add_space(4.0);
        let type_before = state.type_filter;
        show_type_filter_chips(ui, &mut state.type_filter, state.cached_counts, &p);
        needs_repaint |= state.type_filter != type_before;

        ui.add_space(5.0);
        theme::hairline(ui, &p);
        ui.add_space(4.0);

        // Recompute visible rows if the user toggled a type chip this frame.
        state.ensure_rows(ctx.entries, ctx.tree_revision);
    }

    let force_expanded =
        !state.filter_query.trim().is_empty() || state.type_filter != FileTypeFilter::All;

    let mut toggle_dir: Option<(PathBuf, bool)> = None;
    let total_rows = state.cached_rows.len();
    if !ctx.has_workspace || ctx.entries.is_empty() || total_rows == 0 {
        egui::ScrollArea::vertical()
            .id_salt("explorer_tree")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = ROW_GAP;
                if !ctx.has_workspace {
                    let open_hint = format!("Open a folder with {}.", theme::shortcut_label("O"));
                    if theme::empty_state(
                        ui,
                        Some(icons::FOLDER_PLUS),
                        "No workspace open",
                        Some(&open_hint),
                        Some("Open workspace"),
                        &p,
                    ) {
                        action = Some(ExplorerUiAction::OpenWorkspace);
                    }
                } else if ctx.entries.is_empty() {
                    if theme::empty_state(
                        ui,
                        Some(icons::FILE_PLUS),
                        "No visible files",
                        Some("Create your first .http file to get started."),
                        Some("+ New file"),
                        &p,
                    ) {
                        action = Some(ExplorerUiAction::Core(Action::Create(PathBuf::new())));
                    }
                } else {
                    let empty_title = if state.filter_query.trim().is_empty() {
                        match state.type_filter {
                            FileTypeFilter::All => "No matching files",
                            FileTypeFilter::Http => "No .http files",
                            FileTypeFilter::Env => "No .env files",
                            FileTypeFilter::Js => "No .js files",
                        }
                    } else {
                        "No matching files"
                    };
                    if theme::empty_state(
                        ui,
                        Some(icons::SEARCH),
                        empty_title,
                        Some("Try a different search or file type filter."),
                        Some("Clear filters"),
                        &p,
                    ) {
                        state.filter_query.clear();
                        state.type_filter = FileTypeFilter::All;
                        state.focus_filter = true;
                        needs_repaint = true;
                    }
                }
            });
    } else {
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = ROW_GAP;
            egui::ScrollArea::vertical()
                .id_salt("explorer_tree")
                .auto_shrink([false, false])
                .show_rows(ui, ROW_HEIGHT, total_rows, |ui, row_range| {
                    for row in &state.cached_rows[row_range] {
                        ui.push_id(&row.path, |ui| {
                            if row.is_directory {
                                let (row_action, toggled) =
                                    show_folder_row(ui, row, force_expanded, &p);
                                if let Some(core_action) = row_action {
                                    action = Some(ExplorerUiAction::Core(core_action));
                                }
                                if toggled {
                                    toggle_dir = Some((row.path.clone(), row.expanded));
                                }
                            } else if let Some(row_action) = show_file_row(ui, row, ctx, &p) {
                                action = Some(row_action);
                            }
                        });
                    }
                });
        });
    }

    if let Some((path, was_expanded)) = toggle_dir {
        state.set_collapsed(path, was_expanded);
        needs_repaint = true;
    }
    if needs_repaint {
        ui.ctx().request_repaint();
    }

    action
}

fn explorer_menu_button(ui: &mut egui::Ui, open: bool, p: &Palette) -> egui::Response {
    let size = Vec2::splat(26.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let hovered = response.hovered();
    let pressed = response.is_pointer_button_down_on();

    let (bg, stroke, fg) = if open {
        (
            p.active_tint(p.accent),
            Stroke::new(1.0, p.tint(p.accent, if p.dark { 130 } else { 110 })),
            p.accent,
        )
    } else if pressed {
        (p.widget_active, Stroke::new(1.0, p.border), p.text)
    } else if hovered {
        (p.surface_hover(), Stroke::new(1.0, p.border), p.text)
    } else {
        (
            p.text_edit,
            Stroke::new(1.0, p.tint(p.border, if p.dark { 200 } else { 220 })),
            p.weak,
        )
    };
    let radius = CornerRadius::same(6);
    ui.painter()
        .rect(rect, radius, bg, stroke, egui::StrokeKind::Inside);
    theme::paint_focus_ring(ui.painter(), rect, radius, &response, p);
    let icon_font = icons::font(ui.ctx(), 13.5);
    paint_centered_glyph(
        ui,
        ui.painter(),
        icons::ELLIPSIS,
        &icon_font,
        fg,
        rect.center(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Explorer menu")
    });
    response
}

struct TypeChipSpec<'a> {
    filter: FileTypeFilter,
    label: &'a str,
    count: Option<usize>,
    accent: Color32,
    dot: Option<Color32>,
}

struct MeasuredTypeChip<'a> {
    spec: &'a TypeChipSpec<'a>,
    label_g: std::sync::Arc<egui::Galley>,
    count_g: Option<std::sync::Arc<egui::Galley>>,
    pad_x: f32,
}

impl<'a> MeasuredTypeChip<'a> {
    fn new(ui: &egui::Ui, spec: &'a TypeChipSpec<'a>) -> Self {
        let label_font = FontId::proportional(11.0);
        let count_font = FontId::monospace(10.0);
        let label_g = theme::galley(ui, spec.label, &label_font, Color32::PLACEHOLDER);
        let count_g = spec
            .count
            .map(|n| theme::galley(ui, &n.to_string(), &count_font, Color32::PLACEHOLDER));
        let pad_x = if spec.dot.is_none() { 7.0 } else { 6.0 };
        Self {
            spec,
            label_g,
            count_g,
            pad_x,
        }
    }

    fn width(&self, show_dots: bool, show_counts: bool) -> f32 {
        let dot_w = if show_dots && self.spec.dot.is_some() {
            5.0 + 4.0
        } else {
            0.0
        };
        let count_w = if show_counts {
            self.count_g.as_ref().map_or(0.0, |g| 4.0 + g.size().x)
        } else {
            0.0
        };
        self.pad_x * 2.0 + dot_w + self.label_g.size().x + count_w
    }
}

fn chip_display_mode(chips: &[MeasuredTypeChip<'_>], gap: f32, avail_w: f32) -> (bool, bool) {
    let total_w = |dots: bool, show_counts: bool| -> f32 {
        chips
            .iter()
            .map(|chip| chip.width(dots, show_counts))
            .sum::<f32>()
            + gap * (chips.len().saturating_sub(1) as f32)
    };
    if total_w(true, true) <= avail_w {
        (true, true)
    } else if total_w(true, false) <= avail_w {
        (true, false)
    } else {
        (false, false)
    }
}

fn show_type_filter_chips(
    ui: &mut egui::Ui,
    active: &mut FileTypeFilter,
    counts: FileTypeCounts,
    p: &Palette,
) {
    let specs = [
        TypeChipSpec {
            filter: FileTypeFilter::All,
            label: "All",
            count: None,
            accent: p.accent,
            dot: None,
        },
        TypeChipSpec {
            filter: FileTypeFilter::Http,
            label: ".http",
            count: Some(counts.http),
            accent: p.accent,
            dot: Some(p.accent),
        },
        TypeChipSpec {
            filter: FileTypeFilter::Env,
            label: ".env",
            count: Some(counts.env),
            accent: p.success,
            dot: Some(p.success),
        },
        TypeChipSpec {
            filter: FileTypeFilter::Js,
            label: ".js",
            count: Some(counts.js),
            accent: p.warning,
            dot: Some(p.warning),
        },
    ];

    let gap = 4.0;
    let chips: Vec<MeasuredTypeChip<'_>> = specs
        .iter()
        .map(|spec| MeasuredTypeChip::new(ui, spec))
        .collect();
    let (show_dots, show_counts) = chip_display_mode(&chips, gap, ui.available_width());

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for chip in chips {
            let spec = chip.spec;
            let is_active = *active == spec.filter;
            let resp = paint_type_chip(ui, chip, is_active, show_dots, show_counts, p);
            let resp = if let Some(count) = spec.count {
                resp.on_hover_text(format!("Filter {} files ({count})", spec.label))
            } else {
                resp.on_hover_text("Show all files")
            };
            if resp.clicked() {
                if is_active && spec.filter != FileTypeFilter::All {
                    *active = FileTypeFilter::All;
                } else {
                    *active = spec.filter;
                }
            }
        }
    });
}

fn paint_type_chip(
    ui: &mut egui::Ui,
    chip: MeasuredTypeChip<'_>,
    active: bool,
    show_dots: bool,
    show_counts: bool,
    p: &Palette,
) -> egui::Response {
    let spec = chip.spec;
    let has_dot = show_dots && spec.dot.is_some();
    let w = chip.width(show_dots, show_counts);
    let h = 21.0;

    let (rect, response) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let hovered = response.hovered();
    let empty_type = spec.count == Some(0);

    let (bg, stroke, label_fg, count_fg) = if active {
        (
            p.active_tint(spec.accent),
            Stroke::new(1.0, p.tint(spec.accent, if p.dark { 130 } else { 110 })),
            spec.accent,
            p.tint(spec.accent, 215),
        )
    } else if hovered {
        (
            p.surface_hover(),
            Stroke::new(1.0, p.tint(p.border, 210)),
            p.text,
            p.weak,
        )
    } else {
        (
            p.adaptive_tint(p.text, 8, 5),
            Stroke::new(1.0, p.tint(p.border, if p.dark { 145 } else { 175 })),
            if empty_type {
                p.tint(p.weak, 150)
            } else {
                p.weak
            },
            p.tint(p.weak, if empty_type { 125 } else { 175 }),
        )
    };

    let radius = CornerRadius::same(6);
    let painter = ui.painter();
    painter.rect(rect, radius, bg, stroke, egui::StrokeKind::Inside);
    theme::paint_focus_ring(painter, rect, radius, &response, p);

    let cy = rect.center().y;
    let mut x = rect.left() + chip.pad_x;
    if has_dot && let Some(dot_color) = spec.dot {
        let color = if active || hovered || !empty_type {
            dot_color
        } else {
            p.tint(dot_color, 130)
        };
        painter.circle_filled(egui::pos2(x + 2.5, cy), 2.5, color);
        x += 5.0 + 4.0;
    }

    let label_w = chip.label_g.size().x;
    let label_h = chip.label_g.size().y;
    painter.galley(egui::pos2(x, cy - label_h / 2.0), chip.label_g, label_fg);
    x += label_w;

    if show_counts && let Some(cg) = chip.count_g {
        let ch = cg.size().y;
        painter.galley(egui::pos2(x + 4.0, cy - ch / 2.0), cg, count_fg);
    }

    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), active, spec.label)
    });
    response
}

fn show_folder_row(
    ui: &mut egui::Ui,
    row: &FlatExplorerRow,
    force_expanded: bool,
    p: &Palette,
) -> (Option<Action>, bool) {
    let mut action = None;
    let mut toggled = false;
    let name = row.name.as_str();
    let depth = row.depth;
    let expanded = row.expanded;
    let width = ui.available_width().max(1.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ROW_HEIGHT), Sense::click());

    let plus_rect = egui::Rect::from_center_size(
        egui::pos2(rect.right() - 12.0, rect.center().y),
        Vec2::splat(18.0),
    );
    let plus_id = ui.make_persistent_id(("folder_plus", &row.path));
    let plus_resp = ui.interact(plus_rect, plus_id, Sense::click());
    let plus_label = format!("New file in {name}…");
    plus_resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &plus_label)
    });

    let plus_hovered = plus_resp.hovered();
    let row_hovered = response.hovered() || plus_hovered || plus_resp.has_focus();

    let painter = ui.painter();
    theme::paint_sidebar_row_bg(painter, rect, false, row_hovered, p);
    theme::paint_focus_ring(painter, rect, CornerRadius::same(6), &response, p);
    paint_indent_guides(painter, rect, depth, p);

    let mut x = rect.left() + 6.0 + (depth as f32) * INDENT;
    let cy = rect.center().y;

    // Chevron
    let chevron = if expanded {
        icons::CHEVRON_DOWN
    } else {
        icons::CHEVRON_RIGHT
    };
    let chevron_font = icons::font(ui.ctx(), 11.5);
    paint_centered_glyph(
        ui,
        painter,
        chevron,
        &chevron_font,
        p.weak,
        egui::pos2(x + CHEVRON_SLOT / 2.0, cy),
    );
    x += CHEVRON_SLOT + 2.0;

    // Folder icon
    let folder_icon = if expanded {
        icons::FOLDER_OPEN
    } else {
        icons::FOLDER
    };
    let folder_color = if expanded {
        p.tint(p.text, if p.dark { 195 } else { 180 })
    } else {
        p.weak
    };
    let icon_font = icons::font(ui.ctx(), 13.5);
    paint_centered_glyph(
        ui,
        painter,
        folder_icon,
        &icon_font,
        folder_color,
        egui::pos2(x + ICON_SLOT / 2.0, cy),
    );
    x += ICON_SLOT + 5.0;

    // Truncated folder name (constant right reserve so text never jumps on hover).
    let right_reserve = 24.0;
    let max_text_w = (rect.right() - right_reserve - x).max(0.0);
    let name_font = FontId::proportional(13.0);
    let name_galley = theme::galley_truncated(ui, name, max_text_w, &name_font, p.text);
    painter.galley(
        egui::pos2(x, cy - name_galley.size().y / 2.0),
        name_galley,
        p.text,
    );

    // Subtle hover/focus-revealed quick `+` new file icon on the right edge of the folder row.
    if row_hovered {
        if plus_hovered {
            painter.rect_filled(
                plus_rect,
                CornerRadius::same(4),
                p.tint(p.text, if p.dark { 26 } else { 18 }),
            );
        }
        theme::paint_focus_ring(painter, plus_rect, CornerRadius::same(4), &plus_resp, p);
        let plus_font = icons::font(ui.ctx(), 12.0);
        let plus_color = if plus_hovered || plus_resp.has_focus() {
            p.text
        } else {
            p.weak
        };
        paint_centered_glyph(
            ui,
            painter,
            icons::PLUS,
            &plus_font,
            plus_color,
            plus_rect.center(),
        );
    }

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name));

    if plus_resp.clicked() {
        action = Some(Action::Create(row.path.clone()));
    } else if response.clicked() && !force_expanded {
        toggled = true;
    }

    let _ = plus_resp.on_hover_text(&plus_label);
    let response = response.on_hover_text(row.path.display().to_string());

    response.context_menu(|ui| {
        if ui.button("New file here…").clicked() {
            action = Some(Action::Create(row.path.clone()));
            ui.close();
        }
        if ui.button("New folder here…").clicked() {
            action = Some(Action::CreateDir(row.path.clone()));
            ui.close();
        }
        if ui.button("Rename…").clicked() {
            action = Some(Action::RenameDir(row.path.clone()));
            ui.close();
        }
        ui.separator();
        if ui
            .button(egui::RichText::new("Delete…").color(p.danger))
            .clicked()
        {
            action = Some(Action::DeleteDir(row.path.clone()));
            ui.close();
        }
    });

    (action, toggled)
}

fn show_file_row(
    ui: &mut egui::Ui,
    row: &FlatExplorerRow,
    ctx: &ExplorerContext<'_>,
    p: &Palette,
) -> Option<ExplorerUiAction> {
    let mut action = None;
    let name = row.name.as_str();
    let depth = row.depth;
    let is_selected = ctx.selected == Some(row.path.as_path());
    let is_dirty = is_selected && ctx.selected_dirty;
    let is_active_env = ctx.selected_env == Some(row.path.as_path());
    let is_selectable_env = ctx
        .environments
        .iter()
        .any(|env_path| env_path.as_path() == row.path.as_path());

    let width = ui.available_width().max(1.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ROW_HEIGHT), Sense::click());
    let hovered = response.hovered();

    let painter = ui.painter();
    theme::paint_sidebar_row_bg(painter, rect, is_selected, hovered, p);
    theme::paint_focus_ring(painter, rect, CornerRadius::same(6), &response, p);
    paint_indent_guides(painter, rect, depth, p);

    let mut x = rect.left() + 6.0 + (depth as f32) * INDENT + CHEVRON_SLOT + 2.0;
    let cy = rect.center().y;

    // File-type icon
    let (icon, icon_color) = theme::file_icon(&row.path, is_active_env, p);
    let icon_font = icons::font(ui.ctx(), 13.5);
    paint_centered_glyph(
        ui,
        painter,
        icon,
        &icon_font,
        icon_color,
        egui::pos2(x + ICON_SLOT / 2.0, cy),
    );
    x += ICON_SLOT + 5.0;

    // Reserve and paint right-side indicators (dirty dot, active env pill).
    let mut right_edge = rect.right() - 6.0;
    if is_dirty {
        let dot_center = egui::pos2(right_edge - 4.0, cy);
        painter.circle_filled(dot_center, 3.5, p.warning);
        right_edge -= 13.0;
    }
    if is_active_env {
        let tag_font = FontId::monospace(9.5);
        let tag_galley = ui
            .ctx()
            .fonts_mut(|f| f.layout_no_wrap("env".to_owned(), tag_font, p.success));
        let tag_size = tag_galley.size() + Vec2::new(8.0, 3.0);
        let tag_rect = egui::Rect::from_min_size(
            egui::pos2(right_edge - tag_size.x, cy - tag_size.y / 2.0),
            tag_size,
        );
        painter.rect_filled(tag_rect, CornerRadius::same(4), p.pill_bg(p.success));
        painter.galley(
            tag_rect.left_top() + Vec2::new(4.0, (tag_size.y - tag_galley.size().y) / 2.0),
            tag_galley,
            p.success,
        );
        right_edge -= tag_size.x + 5.0;
    }

    // Truncated file name
    let max_text_w = (right_edge - x).max(0.0);
    let name_font = FontId::proportional(13.0);
    let text_color = if is_selected {
        p.text
    } else {
        p.tint(p.text, if p.dark { 220 } else { 225 })
    };
    let name_galley = theme::galley_truncated(ui, name, max_text_w, &name_font, text_color);
    painter.galley(
        egui::pos2(x, cy - name_galley.size().y / 2.0),
        name_galley,
        text_color,
    );

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name));

    if response.clicked() {
        action = Some(ExplorerUiAction::Core(Action::Open(row.path.clone())));
    }

    let mut tooltip = row.path.display().to_string();
    if is_active_env {
        tooltip.push_str(" · Active environment");
    }
    if is_dirty {
        tooltip.push_str(" · Unsaved changes");
    }
    let response = response.on_hover_text(tooltip);

    response.context_menu(|ui| {
        let parent = row.path.parent().unwrap_or(Path::new("")).to_path_buf();
        if ui.button("Open").clicked() {
            action = Some(ExplorerUiAction::Core(Action::Open(row.path.clone())));
            ui.close();
        }
        if is_selectable_env {
            if is_active_env {
                if ui.button("Clear active environment").clicked() {
                    action = Some(ExplorerUiAction::SelectEnvironment(None));
                    ui.close();
                }
            } else if ui.button("Set as active environment").clicked() {
                action = Some(ExplorerUiAction::SelectEnvironment(Some(row.path.clone())));
                ui.close();
            }
        }
        if ui.button("New file here…").clicked() {
            action = Some(ExplorerUiAction::Core(Action::Create(parent.clone())));
            ui.close();
        }
        if ui.button("New folder here…").clicked() {
            action = Some(ExplorerUiAction::Core(Action::CreateDir(parent)));
            ui.close();
        }
        if ui.button("Rename…").clicked() {
            action = Some(ExplorerUiAction::Core(Action::Rename(row.path.clone())));
            ui.close();
        }
        ui.separator();
        if ui
            .button(egui::RichText::new("Delete…").color(p.danger))
            .clicked()
        {
            action = Some(ExplorerUiAction::Core(Action::Delete(row.path.clone())));
            ui.close();
        }
    });

    action
}

fn paint_indent_guides(painter: &egui::Painter, rect: egui::Rect, depth: usize, p: &Palette) {
    if depth == 0 {
        return;
    }
    let guide_color = p.tint(p.border, if p.dark { 150 } else { 170 });
    let y_range = (rect.top() - ROW_GAP)..=(rect.bottom() + ROW_GAP);
    for level in 0..depth {
        let x = rect.left() + 6.0 + (level as f32) * INDENT + CHEVRON_SLOT / 2.0;
        painter.vline(x, y_range.clone(), Stroke::new(1.0, guide_color));
    }
}

fn paint_centered_glyph(
    ui: &egui::Ui,
    painter: &egui::Painter,
    glyph: &str,
    font: &FontId,
    color: Color32,
    center: egui::Pos2,
) {
    let galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(glyph.to_owned(), font.clone(), color));
    let pos = center - galley.size() / 2.0;
    painter.galley(pos, galley, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chip_display_mode_drops_counts_then_dots_as_width_shrinks() {
        let ctx = egui::Context::default();
        crate::fonts::apply_default(&ctx);
        let p = Palette::new(true);
        let specs = [
            TypeChipSpec {
                filter: FileTypeFilter::All,
                label: "All",
                count: None,
                accent: p.accent,
                dot: None,
            },
            TypeChipSpec {
                filter: FileTypeFilter::Http,
                label: ".http",
                count: Some(28),
                accent: p.accent,
                dot: Some(p.accent),
            },
            TypeChipSpec {
                filter: FileTypeFilter::Env,
                label: ".env",
                count: Some(2),
                accent: p.success,
                dot: Some(p.success),
            },
            TypeChipSpec {
                filter: FileTypeFilter::Js,
                label: ".js",
                count: Some(2),
                accent: p.warning,
                dot: Some(p.warning),
            },
        ];
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let chips: Vec<_> = specs
                .iter()
                .map(|spec| MeasuredTypeChip::new(ui, spec))
                .collect();
            let gap = 4.0;
            let full_w = chips.iter().map(|c| c.width(true, true)).sum::<f32>() + gap * 3.0;
            let dots_only_w = chips.iter().map(|c| c.width(true, false)).sum::<f32>() + gap * 3.0;
            assert_eq!(chip_display_mode(&chips, gap, full_w), (true, true));
            assert_eq!(chip_display_mode(&chips, gap, full_w - 1.0), (true, false));
            assert_eq!(chip_display_mode(&chips, gap, dots_only_w), (true, false));
            assert_eq!(
                chip_display_mode(&chips, gap, dots_only_w - 1.0),
                (false, false)
            );
        })
        .textures_delta
        .clear();
    }
}
