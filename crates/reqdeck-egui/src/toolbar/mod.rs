mod session_popover;
mod variables_popover;

use crate::{
    icons,
    theme::{self, Palette, Tip as _},
};
use eframe::egui;
use reqdeck_core::env::VarEntrySummary;
use session_popover::show_session_popover;
use std::path::{Path, PathBuf};
use variables_popover::show_variables_popover;

pub struct ScriptVarRow {
    pub name: String,
    /// `None` when the variable is secret-named so secret values are never cloned into UI DTOs.
    pub value: Option<String>,
}

pub fn session_popup_id() -> egui::Id {
    egui::Id::unique("toolbar_session_menu")
}

pub fn variables_popup_id() -> egui::Id {
    egui::Id::unique("toolbar_variables_menu")
}

pub struct ToolbarContext<'a> {
    pub workspace_root: Option<&'a Path>,
    pub environments: &'a [PathBuf],
    pub selected_environment: Option<&'a Path>,
    pub environment_label: &'a str,
    pub variables_count: usize,
    pub variables_error: Option<&'a str>,
    pub has_buffer: bool,
    pub folder_picker_busy: bool,
    pub session_count: usize,
    pub cached_entries: &'a [(PathBuf, String, u16)],
    pub script_vars: &'a [ScriptVarRow],
    pub scripts_enabled: bool,
    pub sidebar_open: bool,
    pub dark: bool,
}

pub enum ToolbarAction {
    OpenFolder,
    OpenPath,
    Save,
    ToggleFinder,
    Import,
    ImportPostman,
    ImportCurl,
    ToggleSidebar,
    SetTheme(bool),
    OpenFonts,
    ToggleScripts,
    RevokeScriptTrust,
    SelectEnvironment(Option<PathBuf>),
    RemoveCached(PathBuf, String),
    RemoveScriptVar(String),
    ClearScriptVars,
    ClearAllSession,
    CopyWorkspacePath(PathBuf),
}

struct Shortcuts {
    open: String,
    save: String,
    find: String,
    sidebar: String,
}

pub fn show(
    ui: &mut egui::Ui,
    ctx: &ToolbarContext<'_>,
    load_variables: &mut dyn FnMut() -> Vec<VarEntrySummary>,
) -> Option<ToolbarAction> {
    let p = Palette::of(ui.ctx());
    let mut action = None;
    let has_workspace = ctx.workspace_root.is_some();
    let compact = ui.available_width() < 800.0;

    let shortcuts = Shortcuts {
        open: theme::shortcut_label("O"),
        save: theme::shortcut_label("S"),
        find: theme::shortcut_label("P"),
        sidebar: theme::shortcut_label("B"),
    };

    let toolbar_rect = ui.available_rect_before_wrap();

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = if compact { 4.0 } else { 8.0 };

        // 1. Sidebar toggle, main menu, and environment selector.
        let sidebar_icon = if ctx.sidebar_open {
            icons::PANEL_LEFT_CLOSE
        } else {
            icons::PANEL_LEFT_OPEN
        };
        if theme::toolbar_icon_button(ui, sidebar_icon, "Toggle sidebar", false, true, &p)
            .tip("Toggle sidebar", Some(&shortcuts.sidebar))
            .clicked()
        {
            action = Some(ToolbarAction::ToggleSidebar);
        }
        show_main_menu_popover(ui, ctx, &shortcuts, &p, &mut action);
        show_env_popover(ui, ctx, compact, &p, &mut action);

        // 2. Variables and Session on the right, with Quick Find centered in the window when the
        //    remaining gap allows it.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            show_session_popover(ui, ctx, &p, &mut action);
            show_variables_popover(ui, ctx, load_variables, &p, &mut action);

            let slot = ui.available_rect_before_wrap();
            let compact_search = slot.width() < 164.0;
            let search_w = if compact_search {
                theme::CONTROL_HEIGHT
            } else {
                (slot.width() - 20.0).clamp(146.0, 360.0)
            };
            let min_x = slot.left() + 4.0;
            let max_x = (slot.right() - 4.0 - search_w).max(min_x);
            let search_x = (toolbar_rect.center().x - search_w / 2.0).clamp(min_x, max_x);
            let search_rect = egui::Rect::from_min_size(
                egui::pos2(search_x, slot.center().y - theme::CONTROL_HEIGHT / 2.0),
                egui::vec2(search_w, theme::CONTROL_HEIGHT),
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(search_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                |ui| {
                    if theme::toolbar_search_button(ui, has_workspace, search_w, compact_search, &p)
                        .tip("Find files and requests", Some(&shortcuts.find))
                        .clicked()
                    {
                        action = Some(ToolbarAction::ToggleFinder);
                    }
                },
            );
        });
    });

    action
}

pub struct SidebarWorkspaceContext<'a> {
    pub workspace_root: Option<&'a Path>,
    pub folder_picker_busy: bool,
    pub workspace_trusted: bool,
}

/// Workspace switcher header card and actions popover placed at the top of the left sidebar.
pub fn show_sidebar_workspace(
    ui: &mut egui::Ui,
    ctx: &SidebarWorkspaceContext<'_>,
) -> Option<ToolbarAction> {
    let p = Palette::of(ui.ctx());
    let mut action = None;
    let shortcut_o = theme::shortcut_label("O");
    let ws_popup_id = ui.make_persistent_id("sidebar_workspace_menu");
    let ws_open = ctx.workspace_root.is_some() && egui::Popup::is_id_open(ui.ctx(), ws_popup_id);
    let trigger = theme::sidebar_workspace_button(ui, ctx.workspace_root, ws_open, &p);
    let Some(root) = ctx.workspace_root else {
        if trigger.clicked() {
            return Some(ToolbarAction::OpenFolder);
        }
        return None;
    };
    egui::Popup::menu(&trigger)
        .id(ws_popup_id)
        .align(egui::RectAlign::BOTTOM_START)
        .gap(6.0)
        .width(272.0)
        .frame(theme::dropdown_frame(&p))
        .show(|ui| {
            show_workspace_popover_contents(
                ui,
                root,
                ctx.folder_picker_busy,
                ctx.workspace_trusted,
                &shortcut_o,
                &p,
                &mut action,
            );
        });
    action
}

fn show_main_menu_popover(
    ui: &mut egui::Ui,
    ctx: &ToolbarContext<'_>,
    shortcuts: &Shortcuts,
    p: &Palette,
    action: &mut Option<ToolbarAction>,
) {
    let has_workspace = ctx.workspace_root.is_some();
    let menu_popup_id = ui.make_persistent_id("toolbar_main_menu");
    let menu_open = egui::Popup::is_id_open(ui.ctx(), menu_popup_id);
    let menu_btn = theme::toolbar_icon_button(ui, icons::MENU, "Main menu", menu_open, true, p)
        .tip("Main menu", None);
    egui::Popup::menu(&menu_btn)
        .id(menu_popup_id)
        .align(egui::RectAlign::BOTTOM_START)
        .gap(6.0)
        .width(260.0)
        .frame(theme::dropdown_frame(p))
        .show(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
            let mut item = |ui: &mut egui::Ui,
                            label: &str,
                            trailing: Option<&str>,
                            enabled: bool,
                            tip: Option<&str>,
                            choice: ToolbarAction| {
                let mut response = theme::dropdown_item(ui, label, trailing, enabled, p);
                if let Some(tip) = tip {
                    response = response.tip(tip, None);
                }
                if response.clicked() {
                    *action = Some(choice);
                    ui.close();
                }
            };

            item(
                ui,
                "Open folder…",
                Some(&shortcuts.open),
                !ctx.folder_picker_busy,
                None,
                ToolbarAction::OpenFolder,
            );
            item(
                ui,
                "Open path…",
                None,
                true,
                Some("Open a folder without a desktop portal"),
                ToolbarAction::OpenPath,
            );
            item(
                ui,
                "Save",
                Some(&shortcuts.save),
                ctx.has_buffer,
                None,
                ToolbarAction::Save,
            );
            theme::dropdown_divider(ui, p);
            item(
                ui,
                "Import OpenAPI…",
                None,
                has_workspace,
                Some("Import OpenAPI 3.0 / 3.1 (YAML or JSON)"),
                ToolbarAction::Import,
            );
            item(
                ui,
                "Import Postman…",
                None,
                has_workspace,
                Some("Import Postman Collection v2.1 (JSON)"),
                ToolbarAction::ImportPostman,
            );
            item(
                ui,
                "Import cURL…",
                None,
                has_workspace,
                Some("Paste a cURL command as a .http request"),
                ToolbarAction::ImportCurl,
            );
            theme::dropdown_divider(ui, p);
            item(
                ui,
                "Run scripts",
                Some(if ctx.scripts_enabled { "On" } else { "Off" }),
                has_workspace,
                Some("Run paired .http.js scripts when sending"),
                ToolbarAction::ToggleScripts,
            );
            item(
                ui,
                if ctx.sidebar_open {
                    "Hide sidebar"
                } else {
                    "Show sidebar"
                },
                Some(&shortcuts.sidebar),
                true,
                None,
                ToolbarAction::ToggleSidebar,
            );
            item(
                ui,
                if ctx.dark {
                    "Light theme"
                } else {
                    "Dark theme"
                },
                None,
                true,
                None,
                ToolbarAction::SetTheme(!ctx.dark),
            );
            item(
                ui,
                "Fonts…",
                None,
                true,
                Some("Customize interface font, editor font, and editor size"),
                ToolbarAction::OpenFonts,
            );
            theme::dropdown_divider(ui, p);
            theme::dropdown_section(ui, &format!("ReqDeck v{}", env!("CARGO_PKG_VERSION")), p);
        });
}

fn show_env_popover(
    ui: &mut egui::Ui,
    ctx: &ToolbarContext<'_>,
    compact_env: bool,
    p: &Palette,
    action: &mut Option<ToolbarAction>,
) {
    let env_popup_id = ui.make_persistent_id(("toolbar_env_menu", ctx.workspace_root));
    let env_open = egui::Popup::is_id_open(ui.ctx(), env_popup_id);
    let env_btn = theme::toolbar_env_button(
        ui,
        ctx.environment_label,
        ctx.selected_environment.is_some(),
        env_open,
        compact_env,
        p,
    )
    .tip("Environment used to fill in {{variables}}", None);
    egui::Popup::menu(&env_btn)
        .id(env_popup_id)
        .align(egui::RectAlign::BOTTOM_START)
        .gap(6.0)
        .width(216.0)
        .frame(theme::dropdown_frame(p))
        .show(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
            theme::dropdown_section(ui, "Environment", p);
            if theme::dropdown_check_item(ui, "None", ctx.selected_environment.is_none(), p)
                .clicked()
            {
                if ctx.selected_environment.is_some() {
                    *action = Some(ToolbarAction::SelectEnvironment(None));
                }
                ui.close();
            }
            if !ctx.environments.is_empty() {
                theme::dropdown_divider(ui, p);
                for path in ctx.environments {
                    let selected = ctx.selected_environment == Some(path.as_path());
                    let name = path.file_stem().unwrap_or_default().to_string_lossy();
                    if theme::dropdown_check_item(ui, name.as_ref(), selected, p).clicked() {
                        if !selected {
                            *action = Some(ToolbarAction::SelectEnvironment(Some(path.clone())));
                        }
                        ui.close();
                    }
                }
            } else {
                theme::dropdown_divider(ui, p);
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new("Add .env files in env/ folder")
                                .small()
                                .color(p.weak),
                        );
                    });
            }
        });
}

fn show_workspace_popover_contents(
    ui: &mut egui::Ui,
    root: &Path,
    folder_picker_busy: bool,
    workspace_trusted: bool,
    shortcut_o: &str,
    p: &Palette,
    action: &mut Option<ToolbarAction>,
) {
    ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
    if theme::workspace_popover_path_card(ui, root, p) {
        *action = Some(ToolbarAction::CopyWorkspacePath(root.to_path_buf()));
        ui.close();
    }
    theme::dropdown_divider(ui, p);
    show_open_workspace_items(ui, folder_picker_busy, shortcut_o, p, action);
    if workspace_trusted {
        theme::dropdown_divider(ui, p);
        show_revoke_script_trust_item(ui, p, action);
    }
}

fn show_open_workspace_items(
    ui: &mut egui::Ui,
    folder_picker_busy: bool,
    shortcut_o: &str,
    p: &Palette,
    action: &mut Option<ToolbarAction>,
) {
    if theme::dropdown_item(ui, "Open folder…", Some(shortcut_o), !folder_picker_busy, p).clicked()
    {
        *action = Some(ToolbarAction::OpenFolder);
        ui.close();
    }
    if theme::dropdown_item(ui, "Open path…", None, true, p)
        .on_hover_text("Open a folder without a desktop portal")
        .clicked()
    {
        *action = Some(ToolbarAction::OpenPath);
        ui.close();
    }
}

fn show_revoke_script_trust_item(
    ui: &mut egui::Ui,
    p: &Palette,
    action: &mut Option<ToolbarAction>,
) {
    if theme::dropdown_warning_item(ui, "Revoke script trust", p)
        .on_hover_text("Require confirmation again before running scripts in this workspace")
        .clicked()
    {
        *action = Some(ToolbarAction::RevokeScriptTrust);
        ui.close();
    }
}
