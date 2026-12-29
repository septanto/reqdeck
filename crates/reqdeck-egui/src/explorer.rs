use crate::{
    icons,
    theme::{self, Palette, Tip as _},
};
use eframe::egui::{self, Color32, CornerRadius, FontId, Sense, Vec2};
use reqdeck_core::{
    editor::SyntaxKind,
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

/// Height of sidebar rows, shared by the file tree and the pinned list.
pub(crate) const ROW_HEIGHT: f32 = 26.0;
/// Space between sidebar rows, so neighboring highlights never touch.
pub(crate) const ROW_GAP: f32 = 2.0;
const INDENT: f32 = 20.0;
const CHEVRON_SLOT: f32 = 16.0;
const FILE_ICON_SLOT: f32 = 16.0;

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

    /// Whether an active filter shows every matching folder expanded.
    fn force_expanded(&self) -> bool {
        !self.filter_query.trim().is_empty() || self.type_filter != FileTypeFilter::All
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

/// File filter, menu, and tree. `above_tree` renders between the filter and the tree.
pub fn show_panel(
    ui: &mut egui::Ui,
    state: &mut ExplorerState,
    ctx: &ExplorerContext<'_>,
    above_tree: impl FnOnce(&mut egui::Ui),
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
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let search_w = (ui.available_width() - theme::CONTROL_HEIGHT - 4.0).max(108.0);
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
                    hint: "Filter files",
                    badge,
                    clear_label: "Clear search",
                    request_focus: focus,
                    dismissible: false,
                    width: Some(search_w),
                },
                &p,
            );
            needs_repaint |= res.changed;

            let menu_id = ui.make_persistent_id("explorer_actions_menu");
            let type_active = state.type_filter != FileTypeFilter::All;
            theme::more_menu(ui, menu_id, "File actions", type_active, &p, |ui| {
                if theme::dropdown_item(ui, "New file…", None, true, &p)
                    .tip("New file in workspace root", None)
                    .clicked()
                {
                    action = Some(ExplorerUiAction::Core(Action::Create(PathBuf::new())));
                    ui.close();
                }
                if theme::dropdown_item(ui, "New folder…", None, true, &p)
                    .tip("New folder in workspace root", None)
                    .clicked()
                {
                    action = Some(ExplorerUiAction::Core(Action::CreateDir(PathBuf::new())));
                    ui.close();
                }
                theme::dropdown_divider(ui, &p);
                needs_repaint |= show_type_filter_items(ui, state, &p);
                theme::dropdown_divider(ui, &p);
                let label = if all_collapsed {
                    "Expand all folders"
                } else {
                    "Collapse all folders"
                };
                if theme::dropdown_item(ui, label, None, has_dirs && !state.force_expanded(), &p)
                    .clicked()
                {
                    if all_collapsed {
                        state.expand_all();
                    } else {
                        state.collapse_all_cached();
                    }
                    ui.close();
                }
                if theme::dropdown_item(ui, "Refresh", None, true, &p)
                    .tip("Reload the file tree from disk", None)
                    .clicked()
                {
                    action = Some(ExplorerUiAction::Refresh);
                    ui.close();
                }
            });
        });
        ui.add_space(12.0);
        above_tree(ui);

        // Apply a search or type filter changed this frame before painting rows.
        state.ensure_rows(ctx.entries, ctx.tree_revision);
    }

    let force_expanded = state.force_expanded();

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

/// Menu rows that restrict the tree to one file type. Choosing the active type again clears it.
fn show_type_filter_items(ui: &mut egui::Ui, state: &mut ExplorerState, p: &Palette) -> bool {
    let mut changed = false;
    for (filter, label, count) in [
        (
            FileTypeFilter::Http,
            "Show only .http",
            state.cached_counts.http,
        ),
        (
            FileTypeFilter::Env,
            "Show only .env",
            state.cached_counts.env,
        ),
        (FileTypeFilter::Js, "Show only .js", state.cached_counts.js),
    ] {
        let selected = state.type_filter == filter;
        let noun = if count == 1 { "file" } else { "files" };
        if theme::dropdown_check_item(ui, label, selected, p)
            .tip(format!("{count} {noun}"), None)
            .clicked()
        {
            state.type_filter = if selected {
                FileTypeFilter::All
            } else {
                filter
            };
            changed = true;
            ui.close();
        }
    }
    changed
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

    let mut x = rect.left() + 4.0 + (depth as f32) * INDENT;
    let cy = rect.center().y;

    // Chevron
    let chevron = if expanded {
        icons::CHEVRON_DOWN
    } else {
        icons::CHEVRON_RIGHT
    };
    let chevron_font = icons::font(ui.ctx(), CHEVRON_SLOT);
    paint_centered_glyph(
        ui,
        painter,
        chevron,
        &chevron_font,
        p.weak,
        egui::pos2(x + CHEVRON_SLOT / 2.0, cy),
    );
    x += CHEVRON_SLOT + 8.0;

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

    // Icons line up with the name of the parent folder, so nesting reads without guides.
    let mut x = rect.left() + 8.0 + (depth as f32) * INDENT;
    let cy = rect.center().y;

    let (icon, icon_size, icon_color) = file_icon(&row.path, is_active_env, p);
    paint_centered_glyph(
        ui,
        painter,
        icon,
        &icons::font(ui.ctx(), icon_size),
        icon_color,
        egui::pos2(x + FILE_ICON_SLOT / 2.0, cy),
    );
    x += FILE_ICON_SLOT + 8.0;

    // Dots on the right mark unsaved changes and the active environment.
    let mut right_edge = rect.right() - 6.0;
    for (shown, color) in [(is_dirty, p.warning), (is_active_env, p.success)] {
        if shown {
            painter.circle_filled(egui::pos2(right_edge - 4.0, cy), 3.5, color);
            right_edge -= 13.0;
        }
    }

    // Truncated file name
    let max_text_w = (right_edge - x).max(0.0);
    let name_font = FontId::proportional(13.0);
    let text_color = p.text;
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

/// Glyph, size, and color marking a file's type.
///
/// `.http` files are the most common, so they get the smallest and quietest mark.
fn file_icon(path: &Path, is_active_env: bool, p: &Palette) -> (&'static str, f32, Color32) {
    match SyntaxKind::for_path(path) {
        SyntaxKind::Http => (icons::CIRCLE, 12.0, p.weak),
        SyntaxKind::Js => (icons::CODE, FILE_ICON_SLOT, p.warning),
        SyntaxKind::Env if is_active_env => (icons::FILE_KEY, FILE_ICON_SLOT, p.success),
        SyntaxKind::Env => (icons::FILE_KEY, FILE_ICON_SLOT, p.weak),
        SyntaxKind::Plain => (icons::FILE, FILE_ICON_SLOT, p.weak),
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
    fn file_icons_differ_by_type_and_mark_the_active_environment() {
        let p = Palette::new(true);
        let icon = |path: &str, active| file_icon(Path::new(path), active, &p);

        assert_eq!(icon("api.http", false).0, icons::CIRCLE);
        assert_eq!(icon("api.http.js", false).0, icons::CODE);
        assert_eq!(icon("notes.md", false).0, icons::FILE);

        let (inactive, _, inactive_color) = icon("env/dev.env", false);
        let (active, _, active_color) = icon("env/dev.env", true);
        assert_eq!((inactive, active), (icons::FILE_KEY, icons::FILE_KEY));
        assert_eq!((inactive_color, active_color), (p.weak, p.success));
    }
}
