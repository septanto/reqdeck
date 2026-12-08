use crate::{
    icons,
    response::SplitDirection,
    theme::{self, Palette},
};
use eframe::egui;
use std::path::{Path, PathBuf};

pub struct ScriptVarRow {
    pub name: String,
    pub value: String,
    pub is_secret: bool,
    pub shadowed_by_file_var: bool,
}

pub struct ToolbarContext<'a> {
    pub workspace_root: Option<&'a Path>,
    pub environments: &'a [PathBuf],
    pub selected_environment: Option<&'a Path>,
    pub environment_label: &'a str,
    pub has_buffer: bool,
    pub buffer_dirty: bool,
    pub folder_picker_busy: bool,
    pub can_send: bool,
    pub send_tooltip: &'a str,
    pub cached_entries: &'a [(PathBuf, String, u16)],
    pub script_vars: &'a [ScriptVarRow],
    pub scripts_enabled: bool,
    pub workspace_trusted: bool,
    pub sidebar_open: bool,
    pub dark: bool,
    pub split: SplitDirection,
}

pub enum ToolbarAction {
    OpenFolder,
    OpenPath,
    Save,
    ToggleFinder,
    Import,
    ToggleSidebar,
    ToggleTheme,
    ToggleScripts,
    RevokeScriptTrust,
    SetSplit(SplitDirection),
    SelectEnvironment(Option<PathBuf>),
    RemoveCached(PathBuf, String),
    RemoveScriptVar(String),
    ClearAllSession,
    Send,
    CopyWorkspacePath(PathBuf),
}

pub fn show(ui: &mut egui::Ui, ctx: &ToolbarContext<'_>) -> Option<ToolbarAction> {
    let p = Palette::of(ui.ctx());
    let mut action = None;
    let has_workspace = ctx.workspace_root.is_some();
    let available_w = ui.available_width();
    let compact_search = available_w < 860.0;
    let compact_cached = available_w < 820.0;
    let compact_env = available_w < 800.0;
    let compact_brand = available_w < 780.0;
    let item_gap = if available_w < 800.0 { 4.0 } else { 6.0 };

    let shortcut_o = theme::shortcut_label("O");
    let shortcut_s = theme::shortcut_label("S");
    let shortcut_p = theme::shortcut_label("P");
    let shortcut_b = theme::shortcut_label("B");

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = item_gap;

        // 1. Branded Main Menu dropdown trigger (`[■ Posterman ⌄]`).
        let menu_popup_id = ui.make_persistent_id("toolbar_main_menu");
        let menu_open = egui::Popup::is_id_open(ui.ctx(), menu_popup_id);
        let menu_btn = theme::toolbar_brand_menu_button(ui, menu_open, compact_brand, &p)
            .on_hover_text("Main menu");
        egui::Popup::menu(&menu_btn)
            .id(menu_popup_id)
            .align(egui::RectAlign::BOTTOM_START)
            .gap(6.0)
            .width(244.0)
            .frame(theme::dropdown_frame(&p))
            .show(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 2.0);

                theme::dropdown_section(ui, "Workspace", &p);
                if theme::dropdown_item(
                    ui,
                    icons::FOLDER_OPEN,
                    "Open folder…",
                    Some(&shortcut_o),
                    !ctx.folder_picker_busy,
                    None,
                    &p,
                )
                .clicked()
                {
                    action = Some(ToolbarAction::OpenFolder);
                    ui.close();
                }
                if theme::dropdown_item(
                    ui,
                    icons::FOLDER_INPUT,
                    "Open path…",
                    None,
                    true,
                    None,
                    &p,
                )
                .on_hover_text("Open a folder without a desktop portal")
                .clicked()
                {
                    action = Some(ToolbarAction::OpenPath);
                    ui.close();
                }
                if theme::dropdown_item(
                    ui,
                    icons::IMPORT,
                    "Import…",
                    None,
                    has_workspace,
                    None,
                    &p,
                )
                .on_hover_text("Import OpenAPI 3.0 / 3.1 (YAML or JSON)")
                .clicked()
                {
                    action = Some(ToolbarAction::Import);
                    ui.close();
                }
                if theme::dropdown_check_item(
                    ui,
                    Some(icons::CODE),
                    None,
                    "Run scripts",
                    ctx.scripts_enabled,
                    &p,
                )
                .on_hover_text("Execute paired .http.js sidecar scripts on Send")
                .clicked()
                {
                    action = Some(ToolbarAction::ToggleScripts);
                    ui.close();
                }
                if has_workspace
                    && ctx.workspace_trusted
                    && theme::dropdown_item(
                        ui,
                        icons::ALERT_CIRCLE,
                        "Revoke script trust",
                        None,
                        true,
                        Some(p.warning),
                        &p,
                    )
                    .on_hover_text("Require confirmation again before running scripts in this workspace")
                    .clicked()
                {
                    action = Some(ToolbarAction::RevokeScriptTrust);
                    ui.close();
                }

                theme::dropdown_divider(ui, &p);
                theme::dropdown_section(ui, "File", &p);
                if theme::dropdown_item(
                    ui,
                    icons::SAVE,
                    "Save",
                    Some(&shortcut_s),
                    ctx.has_buffer,
                    ctx.buffer_dirty.then_some(p.warning),
                    &p,
                )
                .clicked()
                {
                    action = Some(ToolbarAction::Save);
                    ui.close();
                }
                if theme::dropdown_item(
                    ui,
                    icons::SEARCH,
                    "Find…",
                    Some(&shortcut_p),
                    has_workspace,
                    None,
                    &p,
                )
                .on_hover_text("Fuzzy file finder")
                .clicked()
                {
                    action = Some(ToolbarAction::ToggleFinder);
                    ui.close();
                }

                theme::dropdown_divider(ui, &p);
                theme::dropdown_section(ui, "View", &p);
                let (sidebar_icon, sidebar_text) = if ctx.sidebar_open {
                    (icons::PANEL_LEFT_CLOSE, "Hide sidebar")
                } else {
                    (icons::PANEL_LEFT_OPEN, "Show sidebar")
                };
                if theme::dropdown_item(
                    ui,
                    sidebar_icon,
                    sidebar_text,
                    Some(&shortcut_b),
                    true,
                    None,
                    &p,
                )
                .clicked()
                {
                    action = Some(ToolbarAction::ToggleSidebar);
                    ui.close();
                }
                let (split_icon, split_text, next_split) = match ctx.split {
                    SplitDirection::Horizontal => (
                        icons::PANEL_RIGHT,
                        "Vertical split",
                        SplitDirection::Vertical,
                    ),
                    SplitDirection::Vertical => (
                        icons::PANEL_BOTTOM,
                        "Horizontal split",
                        SplitDirection::Horizontal,
                    ),
                };
                if theme::dropdown_item(ui, split_icon, split_text, None, true, None, &p).clicked()
                {
                    action = Some(ToolbarAction::SetSplit(next_split));
                    ui.close();
                }
                let (theme_icon, theme_text) = if ctx.dark {
                    (icons::SUN, "Light theme")
                } else {
                    (icons::MOON, "Dark theme")
                };
                if theme::dropdown_item(ui, theme_icon, theme_text, None, true, None, &p).clicked()
                {
                    action = Some(ToolbarAction::ToggleTheme);
                    ui.close();
                }

                theme::dropdown_divider(ui, &p);
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Posterman").small().color(p.weak));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                                            .small()
                                            .monospace()
                                            .color(p.weak),
                                    );
                                },
                            );
                        });
                    });
            });

        theme::vertical_hairline(ui, 16.0, &p);

        // 2. Quick navigation & file controls.
        let sidebar_icon = if ctx.sidebar_open {
            icons::PANEL_LEFT_CLOSE
        } else {
            icons::PANEL_LEFT_OPEN
        };
        if theme::toolbar_icon_button(
            ui,
            sidebar_icon,
            "Toggle sidebar",
            false,
            true,
            None,
            &p,
        )
        .on_hover_text(format!("Toggle sidebar ({shortcut_b})"))
        .clicked()
        {
            action = Some(ToolbarAction::ToggleSidebar);
        }

        if theme::toolbar_search_button(ui, has_workspace, compact_search, &p)
            .on_hover_text(format!("Fuzzy file finder ({shortcut_p})"))
            .clicked()
        {
            action = Some(ToolbarAction::ToggleFinder);
        }

        let save_tip = if ctx.buffer_dirty {
            format!("Save changes ({shortcut_s})")
        } else {
            format!("Save ({shortcut_s})")
        };
        if theme::toolbar_icon_button(
            ui,
            icons::SAVE,
            "Save",
            false,
            ctx.has_buffer,
            ctx.buffer_dirty.then_some(p.warning),
            &p,
        )
        .on_hover_text(save_tip)
        .clicked()
        {
            action = Some(ToolbarAction::Save);
        }

        theme::vertical_hairline(ui, 16.0, &p);

        // 3. Environment dropdown pill, optional cached popover trigger, and primary Send button.
        let env_popup_id = ui.make_persistent_id(("toolbar_env_menu", ctx.workspace_root));
        let env_open = egui::Popup::is_id_open(ui.ctx(), env_popup_id);
        let env_btn = theme::toolbar_env_button(
            ui,
            ctx.environment_label,
            ctx.selected_environment.is_some(),
            env_open,
            compact_env,
            &p,
        )
        .on_hover_text(
            "File variables → selected environment → .env.local → process environment",
        );
        egui::Popup::menu(&env_btn)
            .id(env_popup_id)
            .align(egui::RectAlign::BOTTOM_START)
            .gap(6.0)
            .width(216.0)
            .frame(theme::dropdown_frame(&p))
            .show(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 2.0);
                theme::dropdown_section(ui, "Environment", &p);
                if theme::dropdown_check_item(
                    ui,
                    Some(icons::GLOBE),
                    None,
                    "None",
                    ctx.selected_environment.is_none(),
                    &p,
                )
                .clicked()
                {
                    if ctx.selected_environment.is_some() {
                        action = Some(ToolbarAction::SelectEnvironment(None));
                    }
                    ui.close();
                }
                if !ctx.environments.is_empty() {
                    theme::dropdown_divider(ui, &p);
                    for path in ctx.environments {
                        let selected = ctx.selected_environment == Some(path.as_path());
                        let name = path.file_stem().unwrap_or_default().to_string_lossy();
                        let icon_color = if selected { p.success } else { p.warning };
                        if theme::dropdown_check_item(
                            ui,
                            Some(icons::FILE_KEY),
                            Some(icon_color),
                            name.as_ref(),
                            selected,
                            &p,
                        )
                        .clicked()
                        {
                            if !selected {
                                action = Some(ToolbarAction::SelectEnvironment(Some(path.clone())));
                            }
                            ui.close();
                        }
                    }
                } else {
                    theme::dropdown_divider(ui, &p);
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

        let scripts_tip = if ctx.scripts_enabled {
            "Scripts enabled · click to bypass .http.js sidecars"
        } else {
            "Scripts disabled · click to enable .http.js sidecars"
        };
        if theme::toolbar_icon_button(
            ui,
            icons::CODE,
            "Scripts",
            ctx.scripts_enabled,
            has_workspace,
            None,
            &p,
        )
        .on_hover_text(scripts_tip)
        .clicked()
        {
            action = Some(ToolbarAction::ToggleScripts);
        }

        let session_popup_id = ui.make_persistent_id("toolbar_session_menu");
        let total_session = ctx.cached_entries.len() + ctx.script_vars.len();
        if total_session > 0 {
            let accessible_label = format!("Session ({total_session})");
            let display_text = if compact_cached {
                total_session.to_string()
            } else {
                accessible_label.clone()
            };
            let session_open = egui::Popup::is_id_open(ui.ctx(), session_popup_id);
            let session_btn = theme::labeled_icon_button_accessible(
                ui,
                icons::DATABASE,
                &display_text,
                &accessible_label,
                session_open,
                true,
                &p,
            )
            .on_hover_text(format!(
                "{accessible_label} · in-memory script variables and # @name responses · cleared on env or workspace switch"
            ));
            egui::Popup::menu(&session_btn)
                .id(session_popup_id)
                .align(egui::RectAlign::BOTTOM_START)
                .gap(6.0)
                .width(320.0)
                .frame(theme::dropdown_frame(&p))
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                    egui::ScrollArea::vertical()
                        .id_salt("session_items_list")
                        .max_height(280.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            if !ctx.script_vars.is_empty() {
                                theme::dropdown_section(ui, "Script variables", &p);
                                for row in ctx.script_vars {
                                    let reveal_id =
                                        ui.make_persistent_id(("reveal_script_var", &row.name));
                                    let revealed = !row.is_secret
                                        && ui.ctx().data(|d| {
                                            d.get_temp::<bool>(reveal_id).unwrap_or(false)
                                        });
                                    egui::Frame::new()
                                        .inner_margin(egui::Margin::symmetric(6, 2))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        if theme::danger_icon_button(
                                                            ui,
                                                            icons::X,
                                                            "×",
                                                            egui::Vec2::splat(20.0),
                                                            &p,
                                                        )
                                                        .on_hover_text(format!(
                                                            "Remove variable {}",
                                                            row.name
                                                        ))
                                                        .clicked()
                                                        {
                                                            action = Some(
                                                                ToolbarAction::RemoveScriptVar(
                                                                    row.name.clone(),
                                                                ),
                                                            );
                                                            if total_session == 1 {
                                                                ui.close();
                                                            }
                                                        }
                                                        if !row.is_secret
                                                            && ui
                                                                .small_button(if revealed {
                                                                    "Hide"
                                                                } else {
                                                                    "Show"
                                                                })
                                                                .on_hover_text(
                                                                    "Reveal or mask value",
                                                                )
                                                                .clicked()
                                                        {
                                                            ui.ctx().data_mut(|d| {
                                                                d.insert_temp(reveal_id, !revealed);
                                                            });
                                                        }
                                                        ui.with_layout(
                                                            egui::Layout::left_to_right(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                ui.label(
                                                                    egui::RichText::new(&row.name)
                                                                        .monospace()
                                                                        .small()
                                                                        .strong()
                                                                        .color(p.text),
                                                                );
                                                                let shown_val = if revealed {
                                                                    row.value.as_str()
                                                                } else {
                                                                    "••••••"
                                                                };
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        egui::RichText::new(
                                                                            shown_val,
                                                                        )
                                                                        .monospace()
                                                                        .small()
                                                                        .color(p.weak),
                                                                    )
                                                                    .truncate(),
                                                                );
                                                            },
                                                        );
                                                    },
                                                );
                                            });
                                            if row.shadowed_by_file_var {
                                                ui.label(
                                                    egui::RichText::new(format!(
                                                        "Shadowed by @{} in open file",
                                                        row.name
                                                    ))
                                                    .small()
                                                    .color(p.warning),
                                                );
                                            }
                                        });
                                }
                                if !ctx.cached_entries.is_empty() {
                                    theme::dropdown_divider(ui, &p);
                                }
                            }

                            if !ctx.cached_entries.is_empty() {
                                theme::dropdown_section(ui, "Cached responses", &p);
                                for (path, id, status) in ctx.cached_entries {
                                    egui::Frame::new()
                                        .inner_margin(egui::Margin::symmetric(6, 2))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                let color = theme::status_color(*status, &p);
                                                theme::pill(
                                                    ui,
                                                    status.to_string(),
                                                    color,
                                                    p.tint(color, if p.dark { 44 } else { 30 }),
                                                );
                                                let label = format!(
                                                    "{}#{id}",
                                                    posterman_core::response_ref::display_posix_path(
                                                        path
                                                    )
                                                );
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        if theme::danger_icon_button(
                                                            ui,
                                                            icons::X,
                                                            "×",
                                                            egui::Vec2::splat(20.0),
                                                            &p,
                                                        )
                                                        .on_hover_text(format!(
                                                            "Remove cached @{id}"
                                                        ))
                                                        .clicked()
                                                        {
                                                            action =
                                                                Some(ToolbarAction::RemoveCached(
                                                                    path.clone(),
                                                                    id.clone(),
                                                                ));
                                                            if total_session == 1 {
                                                                ui.close();
                                                            }
                                                        }
                                                        ui.with_layout(
                                                            egui::Layout::left_to_right(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        egui::RichText::new(&label)
                                                                            .monospace()
                                                                            .small()
                                                                            .color(p.text),
                                                                    )
                                                                    .truncate(),
                                                                )
                                                                .on_hover_text(&label);
                                                            },
                                                        );
                                                    },
                                                );
                                            });
                                        });
                                }
                            }
                        });
                    theme::dropdown_divider(ui, &p);
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if ui.add(theme::danger(&p, "Clear all")).clicked() {
                                    action = Some(ToolbarAction::ClearAllSession);
                                    ui.close();
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.button("Close").clicked() {
                                            ui.close();
                                        }
                                    },
                                );
                            });
                        });
                });
        } else if egui::Popup::is_id_open(ui.ctx(), session_popup_id) {
            egui::Popup::close_id(ui.ctx(), session_popup_id);
        }

        if theme::toolbar_send_button(ui, ctx.can_send, &p)
            .on_hover_text(ctx.send_tooltip)
            .clicked()
        {
            action = Some(ToolbarAction::Send);
        }

        // 4. Right-aligned controls: theme toggle icon button + workspace dropdown chip.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = item_gap;

            let (theme_icon, theme_label, theme_tip) = if ctx.dark {
                (icons::SUN, "Light", "Switch to light theme")
            } else {
                (icons::MOON, "Dark", "Switch to dark theme")
            };
            if theme::toolbar_icon_button(ui, theme_icon, theme_label, false, true, None, &p)
                .on_hover_text(theme_tip)
                .clicked()
            {
                action = Some(ToolbarAction::ToggleTheme);
            }

            theme::vertical_hairline(ui, 16.0, &p);

            let ws_popup_id = ui.make_persistent_id("toolbar_workspace_menu");
            let ws_open = ctx.workspace_root.is_some()
                && egui::Popup::is_id_open(ui.ctx(), ws_popup_id);
            let chip = theme::workspace_chip(ui, ctx.workspace_root, ws_open, &p);
            let Some(root) = ctx.workspace_root else {
                if chip.clicked() {
                    action = Some(ToolbarAction::OpenFolder);
                }
                return;
            };
            egui::Popup::menu(&chip)
                .id(ws_popup_id)
                .align(egui::RectAlign::BOTTOM_END)
                .gap(6.0)
                .width(256.0)
                .frame(theme::dropdown_frame(&p))
                .show(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 2.0);
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(root.display().to_string())
                                        .small()
                                        .monospace()
                                        .color(p.weak),
                                )
                                .wrap(),
                            );
                        });
                    theme::dropdown_divider(ui, &p);
                    if theme::dropdown_item(ui, icons::COPY, "Copy path", None, true, None, &p)
                        .clicked()
                    {
                        action = Some(ToolbarAction::CopyWorkspacePath(root.to_path_buf()));
                        ui.close();
                    }
                    if ctx.workspace_trusted
                        && theme::dropdown_item(
                            ui,
                            icons::ALERT_CIRCLE,
                            "Revoke script trust",
                            None,
                            true,
                            Some(p.warning),
                            &p,
                        )
                        .on_hover_text(
                            "Require confirmation again before running scripts in this workspace",
                        )
                        .clicked()
                    {
                        action = Some(ToolbarAction::RevokeScriptTrust);
                        ui.close();
                    }
                    if theme::dropdown_item(
                        ui,
                        icons::FOLDER_OPEN,
                        "Open folder…",
                        Some(&shortcut_o),
                        !ctx.folder_picker_busy,
                        None,
                        &p,
                    )
                    .clicked()
                    {
                        action = Some(ToolbarAction::OpenFolder);
                        ui.close();
                    }
                    if theme::dropdown_item(
                        ui,
                        icons::FOLDER_INPUT,
                        "Open path…",
                        None,
                        true,
                        None,
                        &p,
                    )
                    .on_hover_text("Open a folder without a desktop portal")
                    .clicked()
                    {
                        action = Some(ToolbarAction::OpenPath);
                        ui.close();
                    }
                });
        });
    });

    action
}
