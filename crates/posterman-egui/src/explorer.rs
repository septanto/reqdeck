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

#[derive(Default)]
pub struct ExplorerState {
    collapsed: HashSet<PathBuf>,
    pub filter_open: bool,
    pub filter_query: String,
    focus_filter: bool,
}

impl ExplorerState {
    pub fn reset(&mut self) {
        self.collapsed.clear();
        self.filter_open = false;
        self.filter_query.clear();
        self.focus_filter = false;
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

    pub fn is_collapsed(&self, path: &Path) -> bool {
        self.collapsed.contains(path)
    }

    pub fn set_collapsed(&mut self, path: PathBuf, collapsed: bool) {
        if collapsed {
            self.collapsed.insert(path);
        } else {
            self.collapsed.remove(&path);
        }
    }

    pub fn collapse_all(&mut self, entries: &[Entry]) {
        self.collapsed.clear();
        for dir in explorer::directory_paths(entries) {
            self.collapsed.insert(dir);
        }
    }

    pub fn expand_all(&mut self) {
        self.collapsed.clear();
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
    }

    pub fn on_dir_deleted(&mut self, dir: &Path) {
        self.collapsed.retain(|path| !path.starts_with(dir));
    }
}

pub struct ExplorerContext<'a> {
    pub has_workspace: bool,
    pub entries: &'a [Entry],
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

    let all_dirs = explorer::directory_paths(ctx.entries);
    let has_dirs = !all_dirs.is_empty();
    let all_collapsed = has_dirs && all_dirs.iter().all(|dir| state.is_collapsed(dir));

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
                    state.collapse_all(ctx.entries);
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
    let filtered_entries;
    let visible_entries = if filtering {
        filtered_entries = explorer::filter_tree(ctx.entries, &state.filter_query);
        filtered_entries.as_slice()
    } else {
        ctx.entries
    };

    egui::ScrollArea::vertical()
        .id_salt("explorer_tree")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = ROW_GAP;
            if !ctx.has_workspace {
                show_empty_state(
                    ui,
                    &p,
                    icons::FOLDER_PLUS,
                    "No workspace open",
                    "Open a folder with Ctrl+O.",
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
            } else if visible_entries.is_empty() {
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
            } else if let Some(core_action) =
                show_entries(ui, state, ctx, visible_entries, 0, filtering, &p)
            {
                action = Some(ExplorerUiAction::Core(core_action));
            }
        });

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

fn show_entries(
    ui: &mut egui::Ui,
    state: &mut ExplorerState,
    ctx: &ExplorerContext<'_>,
    entries: &[Entry],
    depth: usize,
    force_expanded: bool,
    p: &Palette,
) -> Option<Action> {
    let mut clicked = None;

    for entry in entries {
        let name = entry.path.file_name().unwrap_or_default().to_string_lossy();
        if entry.is_directory {
            let expanded = force_expanded || !state.is_collapsed(&entry.path);
            if let Some(action) = show_folder_row(
                ui,
                entry,
                name.as_ref(),
                depth,
                expanded,
                state,
                force_expanded,
                p,
            ) {
                clicked = Some(action);
            }
            if expanded
                && let Some(child_action) = show_entries(
                    ui,
                    state,
                    ctx,
                    &entry.children,
                    depth + 1,
                    force_expanded,
                    p,
                )
            {
                clicked = Some(child_action);
            }
        } else if let Some(action) = show_file_row(ui, entry, name.as_ref(), depth, ctx, p) {
            clicked = Some(action);
        }
    }

    clicked
}

#[allow(clippy::too_many_arguments)]
fn show_folder_row(
    ui: &mut egui::Ui,
    entry: &Entry,
    name: &str,
    depth: usize,
    expanded: bool,
    state: &mut ExplorerState,
    force_expanded: bool,
    p: &Palette,
) -> Option<Action> {
    let mut action = None;
    let width = ui.available_width().max(1.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ROW_HEIGHT), Sense::click());

    let plus_rect = egui::Rect::from_center_size(
        egui::pos2(rect.right() - 12.0, rect.center().y),
        Vec2::splat(18.0),
    );
    let hovered = response.hovered();
    let pointer_on_plus = response
        .hover_pos()
        .is_some_and(|pos| plus_rect.contains(pos));

    let painter = ui.painter();
    theme::paint_sidebar_row_bg(painter, rect, false, hovered, p);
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

    // Truncated folder name (reserving space for hover `+` button when hovered)
    let right_reserve = if hovered { 24.0 } else { 6.0 };
    let max_text_w = (rect.right() - right_reserve - x).max(0.0);
    let name_font = FontId::proportional(13.0);
    let display_name = theme::truncate_end(ui, name, max_text_w, &name_font);
    let name_galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(display_name, name_font, p.text));
    painter.galley(
        egui::pos2(x, cy - name_galley.size().y / 2.0),
        name_galley,
        p.text,
    );

    // Subtle hover-revealed quick `+` new file icon on the right edge of the folder row
    if hovered {
        if pointer_on_plus {
            painter.rect_filled(
                plus_rect,
                CornerRadius::same(4),
                p.tint(p.text, if p.dark { 26 } else { 18 }),
            );
        }
        let plus_font = icons::font(ui.ctx(), 12.0);
        let plus_color = if pointer_on_plus { p.text } else { p.weak };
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

    if response.clicked() {
        let clicked_plus = response
            .interact_pointer_pos()
            .is_some_and(|pos| plus_rect.contains(pos));
        if clicked_plus {
            action = Some(Action::Create(entry.path.clone()));
        } else if !force_expanded {
            state.set_collapsed(entry.path.clone(), expanded);
        }
    }

    let response = if pointer_on_plus {
        response.on_hover_text(format!("New file in {name}…"))
    } else {
        response.on_hover_text(entry.path.display().to_string())
    };

    response.context_menu(|ui| {
        if ui.button("New file here…").clicked() {
            action = Some(Action::Create(entry.path.clone()));
            ui.close();
        }
        if ui.button("New folder here…").clicked() {
            action = Some(Action::CreateDir(entry.path.clone()));
            ui.close();
        }
        if ui.button("Rename…").clicked() {
            action = Some(Action::RenameDir(entry.path.clone()));
            ui.close();
        }
        ui.separator();
        if ui
            .button(egui::RichText::new("Delete…").color(p.danger))
            .clicked()
        {
            action = Some(Action::DeleteDir(entry.path.clone()));
            ui.close();
        }
    });

    action
}

fn show_file_row(
    ui: &mut egui::Ui,
    entry: &Entry,
    name: &str,
    depth: usize,
    ctx: &ExplorerContext<'_>,
    p: &Palette,
) -> Option<Action> {
    let mut action = None;
    let is_selected = ctx.selected == Some(entry.path.as_path());
    let is_dirty = is_selected && ctx.selected_dirty;
    let is_active_env = ctx.selected_env == Some(entry.path.as_path());

    let width = ui.available_width().max(1.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ROW_HEIGHT), Sense::click());
    let hovered = response.hovered();

    let painter = ui.painter();
    theme::paint_sidebar_row_bg(painter, rect, is_selected, hovered, p);
    paint_indent_guides(painter, rect, depth, p);

    let mut x = rect.left() + 6.0 + (depth as f32) * INDENT + CHEVRON_SLOT + 2.0;
    let cy = rect.center().y;

    // File-type icon
    let (icon, icon_color) = file_icon(&entry.path, is_active_env, p);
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
    let display_name = theme::truncate_end(ui, name, max_text_w, &name_font);
    let text_color = if is_selected {
        p.text
    } else {
        p.tint(p.text, if p.dark { 220 } else { 225 })
    };
    let name_galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(display_name, name_font, text_color));
    painter.galley(
        egui::pos2(x, cy - name_galley.size().y / 2.0),
        name_galley,
        text_color,
    );

    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), name));

    if response.clicked() {
        action = Some(Action::Open(entry.path.clone()));
    }

    let mut tooltip = entry.path.display().to_string();
    if is_active_env {
        tooltip.push_str(" · Active environment");
    }
    if is_dirty {
        tooltip.push_str(" · Unsaved changes");
    }
    let response = response.on_hover_text(tooltip);

    response.context_menu(|ui| {
        let parent = entry.path.parent().unwrap_or(Path::new("")).to_path_buf();
        if ui.button("Open").clicked() {
            action = Some(Action::Open(entry.path.clone()));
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
            action = Some(Action::Rename(entry.path.clone()));
            ui.close();
        }
        ui.separator();
        if ui
            .button(egui::RichText::new("Delete…").color(p.danger))
            .clicked()
        {
            action = Some(Action::Delete(entry.path.clone()));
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
