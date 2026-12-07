use crate::{
    icons,
    theme::{self, Palette},
};
use eframe::egui::{self, Color32, CornerRadius, FontId, Margin, Sense, Stroke, Vec2};
use posterman_core::explorer::{self, Action, Entry};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

const ROW_HEIGHT: f32 = 24.0;
const ROW_GAP: f32 = 1.5;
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
    pub filter_open: bool,
    pub filter_query: String,
    focus_filter: bool,
    cached_dirs_rev: Option<u64>,
    cached_dirs: Vec<PathBuf>,
    cached_rows_key: Option<(u64, u64, String)>,
    cached_rows: Vec<FlatExplorerRow>,
}

impl ExplorerState {
    pub fn reset(&mut self) {
        self.collapsed.clear();
        self.collapsed_rev = self.collapsed_rev.wrapping_add(1);
        self.filter_open = false;
        self.filter_query.clear();
        self.focus_filter = false;
        self.cached_dirs_rev = None;
        self.cached_dirs.clear();
        self.cached_rows_key = None;
        self.cached_rows.clear();
    }

    pub fn toggle_filter(&mut self) {
        if self.filter_open {
            self.filter_open = false;
            self.filter_query.clear();
            self.focus_filter = false;
        } else {
            self.filter_open = true;
            self.focus_filter = true;
        }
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

    pub fn on_dir_renamed(&mut self, old: &Path, new: &Path) {
        let updated: HashSet<PathBuf> = self
            .collapsed
            .drain()
            .map(|path| {
                if let Ok(rest) = path.strip_prefix(old) {
                    if rest.as_os_str().is_empty() {
                        new.to_path_buf()
                    } else {
                        new.join(rest)
                    }
                } else {
                    path
                }
            })
            .collect();
        self.collapsed = updated;
        self.collapsed_rev = self.collapsed_rev.wrapping_add(1);
    }

    pub fn on_dir_deleted(&mut self, dir: &Path) {
        let before = self.collapsed.len();
        self.collapsed.retain(|path| !path.starts_with(dir));
        if self.collapsed.len() != before {
            self.collapsed_rev = self.collapsed_rev.wrapping_add(1);
        }
    }

    fn ensure_dirs(&mut self, entries: &[Entry], tree_rev: u64) {
        if self.cached_dirs_rev != Some(tree_rev) {
            self.cached_dirs = explorer::directory_paths(entries);
            self.cached_dirs_rev = Some(tree_rev);
        }
    }

    fn ensure_rows(&mut self, entries: &[Entry], tree_rev: u64) {
        let filtering = !self.filter_query.trim().is_empty();
        let effective_collapsed_rev = if filtering { 0 } else { self.collapsed_rev };
        let needs_rebuild = self.cached_rows_key.as_ref().is_none_or(|(t, c, q)| {
            *t != tree_rev || *c != effective_collapsed_rev || q != &self.filter_query
        });
        if !needs_rebuild {
            return;
        }
        self.cached_rows.clear();
        if filtering {
            let filtered = explorer::filter_tree(entries, &self.filter_query);
            flatten_entries(&filtered, 0, true, &self.collapsed, &mut self.cached_rows);
        } else {
            flatten_entries(entries, 0, false, &self.collapsed, &mut self.cached_rows);
        }
        self.cached_rows_key = Some((tree_rev, effective_collapsed_rev, self.filter_query.clone()));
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
}

pub enum ExplorerUiAction {
    Core(Action),
    Refresh,
    OpenWorkspace,
}

pub fn show_panel(
    ui: &mut egui::Ui,
    state: &mut ExplorerState,
    ctx: &ExplorerContext<'_>,
) -> Option<ExplorerUiAction> {
    let p = Palette::of(ui.ctx());
    let mut action = None;

    state.ensure_dirs(ctx.entries, ctx.tree_revision);
    let has_dirs = !state.cached_dirs.is_empty();
    let all_collapsed = has_dirs
        && state
            .cached_dirs
            .iter()
            .all(|dir| state.collapsed.contains(dir));

    // Single-row sleek Explorer header with compact Lucide icon actions.
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        theme::section(ui, "Explorer");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;

            if theme::icon_button(
                ui,
                icons::REFRESH_CW,
                "Refresh",
                false,
                ctx.has_workspace,
                &p,
            )
            .on_hover_text("Reload workspace tree from disk")
            .clicked()
            {
                action = Some(ExplorerUiAction::Refresh);
            }

            let (collapse_icon, collapse_label, collapse_tip) = if all_collapsed {
                (
                    icons::CHEVRONS_UP_DOWN,
                    "Expand all folders",
                    "Expand all folders",
                )
            } else {
                (
                    icons::CHEVRONS_DOWN_UP,
                    "Collapse all folders",
                    "Collapse all folders",
                )
            };
            if theme::icon_button(ui, collapse_icon, collapse_label, false, has_dirs, &p)
                .on_hover_text(collapse_tip)
                .clicked()
            {
                if all_collapsed {
                    state.expand_all();
                } else {
                    state.collapse_all_cached();
                }
            }

            if theme::icon_button(
                ui,
                icons::FOLDER_PLUS,
                "New folder…",
                false,
                ctx.has_workspace,
                &p,
            )
            .on_hover_text("New folder in workspace root")
            .clicked()
            {
                action = Some(ExplorerUiAction::Core(Action::CreateDir(PathBuf::new())));
            }

            if theme::icon_button(
                ui,
                icons::FILE_PLUS,
                "New file…",
                false,
                ctx.has_workspace,
                &p,
            )
            .on_hover_text("New file in workspace root")
            .clicked()
            {
                action = Some(ExplorerUiAction::Core(Action::Create(PathBuf::new())));
            }

            let filter_active = state.filter_open || !state.filter_query.trim().is_empty();
            if theme::icon_button(
                ui,
                icons::SEARCH,
                "Filter files",
                filter_active,
                ctx.has_workspace,
                &p,
            )
            .on_hover_text("Filter workspace files")
            .clicked()
            {
                state.toggle_filter();
            }
        });
    });

    // Optional inline quick-filter bar.
    if state.filter_open && ctx.has_workspace {
        ui.add_space(4.0);
        show_filter_bar(ui, state, &p);
    }

    ui.add_space(4.0);

    let filtering = !state.filter_query.trim().is_empty();
    state.ensure_rows(ctx.entries, ctx.tree_revision);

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
                    show_empty_state(
                        ui,
                        &p,
                        icons::FOLDER_PLUS,
                        "No workspace open",
                        &open_hint,
                        "Open workspace",
                        || action = Some(ExplorerUiAction::OpenWorkspace),
                    );
                } else if ctx.entries.is_empty() {
                    show_empty_state(
                        ui,
                        &p,
                        icons::FILE_PLUS,
                        "No visible files",
                        "Create your first .http file to get started.",
                        "+ New file",
                        || action = Some(ExplorerUiAction::Core(Action::Create(PathBuf::new()))),
                    );
                } else {
                    show_empty_state(
                        ui,
                        &p,
                        icons::SEARCH,
                        "No matching files",
                        "Try a different filename or folder query.",
                        "Clear filter",
                        || {
                            state.filter_query.clear();
                            state.focus_filter = true;
                        },
                    );
                }
            });
    } else {
        egui::ScrollArea::vertical()
            .id_salt("explorer_tree")
            .auto_shrink([false, false])
            .show_rows(ui, ROW_HEIGHT, total_rows, |ui, row_range| {
                ui.spacing_mut().item_spacing.y = ROW_GAP;
                for row in &state.cached_rows[row_range] {
                    if row.is_directory {
                        let (row_action, toggled) = show_folder_row(ui, row, filtering, &p);
                        if let Some(core_action) = row_action {
                            action = Some(ExplorerUiAction::Core(core_action));
                        }
                        if toggled {
                            toggle_dir = Some((row.path.clone(), row.expanded));
                        }
                    } else if let Some(core_action) = show_file_row(ui, row, ctx, &p) {
                        action = Some(ExplorerUiAction::Core(core_action));
                    }
                }
            });
    }

    if let Some((path, was_expanded)) = toggle_dir {
        state.set_collapsed(path, was_expanded);
        ui.ctx().request_repaint();
    }

    action
}

fn show_filter_bar(ui: &mut egui::Ui, state: &mut ExplorerState, p: &Palette) {
    let input_id = ui.make_persistent_id("explorer_filter_input");
    let focused = ui.ctx().memory(|mem| mem.has_focus(input_id));
    let stroke_color = if focused { p.accent } else { p.border };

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
                        .color(p.weak),
                );

                let clear_btn_width = 18.0;
                let edit_width = (ui.available_width() - clear_btn_width - 5.0).max(40.0);
                let output = egui::TextEdit::singleline(&mut state.filter_query)
                    .id(input_id)
                    .frame(egui::Frame::NONE)
                    .hint_text(egui::RichText::new("Filter files…").color(p.weak))
                    .desired_width(edit_width)
                    .show(ui);

                if state.focus_filter {
                    output.response.request_focus();
                    state.focus_filter = false;
                }

                if (output.response.has_focus() || output.response.lost_focus())
                    && ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                {
                    state.filter_query.clear();
                    state.filter_open = false;
                }

                let clear_resp = ui.add(
                    egui::Button::new(icons::rich(ui.ctx(), icons::X).size(12.0).color(p.weak))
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
                    state.filter_query.clear();
                    state.filter_open = false;
                }
            });
        });
}

fn show_empty_state(
    ui: &mut egui::Ui,
    p: &Palette,
    icon: &str,
    title: &str,
    subtitle: &str,
    button_label: &str,
    on_click: impl FnOnce(),
) {
    ui.vertical_centered(|ui| {
        ui.add_space(24.0);
        ui.label(icons::rich(ui.ctx(), icon).size(22.0).color(p.weak));
        ui.add_space(6.0);
        ui.label(egui::RichText::new(title).strong().color(p.text));
        ui.label(egui::RichText::new(subtitle).small().color(p.weak));
        ui.add_space(8.0);
        if ui.add(egui::Button::new(button_label).small()).clicked() {
            on_click();
        }
    });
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
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &plus_label)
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

    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), name));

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
) -> Option<Action> {
    let mut action = None;
    let name = row.name.as_str();
    let depth = row.depth;
    let is_selected = ctx.selected == Some(row.path.as_path());
    let is_dirty = is_selected && ctx.selected_dirty;
    let is_active_env = ctx.selected_env == Some(row.path.as_path());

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
    let (icon, icon_color) = file_icon(&row.path, is_active_env, p);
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
        painter.rect_filled(
            tag_rect,
            CornerRadius::same(4),
            p.tint(p.success, if p.dark { 42 } else { 28 }),
        );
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

    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), name));

    if response.clicked() {
        action = Some(Action::Open(row.path.clone()));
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
            action = Some(Action::Open(row.path.clone()));
            ui.close();
        }
        if ui.button("New file here…").clicked() {
            action = Some(Action::Create(parent.clone()));
            ui.close();
        }
        if ui.button("New folder here…").clicked() {
            action = Some(Action::CreateDir(parent));
            ui.close();
        }
        if ui.button("Rename…").clicked() {
            action = Some(Action::Rename(row.path.clone()));
            ui.close();
        }
        ui.separator();
        if ui
            .button(egui::RichText::new("Delete…").color(p.danger))
            .clicked()
        {
            action = Some(Action::Delete(row.path.clone()));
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

fn file_icon(path: &Path, is_active_env: bool, p: &Palette) -> (&'static str, Color32) {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if ext == "http" {
        (icons::GLOBE, p.accent)
    } else if ext == "env" || file_name == ".env" || file_name.starts_with(".env.") {
        (
            icons::FILE_KEY,
            if is_active_env { p.success } else { p.warning },
        )
    } else if matches!(ext.as_str(), "json" | "yaml" | "yml" | "toml") {
        (icons::FILE_BRACES, p.weak)
    } else if matches!(ext.as_str(), "md" | "txt") {
        (icons::FILE_TEXT, p.weak)
    } else {
        (icons::FILE, p.weak)
    }
}
