use crate::{
    icons,
    response::SplitDirection,
    theme::{self, Palette},
};
use eframe::egui;
use std::path::{Path, PathBuf};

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
    pub cached_count: usize,
    pub show_cached: bool,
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
    SetSplit(SplitDirection),
    SelectEnvironment(Option<PathBuf>),
    ToggleCached,
    Send,
    CopyWorkspacePath(PathBuf),
}

pub fn show(ui: &mut egui::Ui, ctx: &ToolbarContext<'_>) -> Option<ToolbarAction> {
    let p = Palette::of(ui.ctx());
    let mut action = None;
    let has_workspace = ctx.workspace_root.is_some();

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;

        // 1. Branded Main Menu dropdown trigger (`[■ Posterman ⌄]`).
        let menu_popup_id = ui.make_persistent_id("toolbar_main_menu");
        let menu_open = egui::Popup::is_id_open(ui.ctx(), menu_popup_id);
        let menu_btn = theme::toolbar_brand_menu_button(ui, menu_open, &p).on_hover_text("Main menu");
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
                    Some("Ctrl+O"),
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

                theme::dropdown_divider(ui, &p);
                theme::dropdown_section(ui, "File", &p);
                if theme::dropdown_item(
                    ui,
                    icons::SAVE,
                    "Save",
                    Some("Ctrl+S"),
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
                    Some("Ctrl+P"),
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
                    Some("Ctrl+B"),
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
        .on_hover_text("Toggle sidebar (Ctrl+B)")
        .clicked()
        {
            action = Some(ToolbarAction::ToggleSidebar);
        }

        if theme::toolbar_search_button(ui, has_workspace, &p)
            .on_hover_text("Fuzzy file finder (Ctrl+P)")
            .clicked()
        {
            action = Some(ToolbarAction::ToggleFinder);
        }

        let save_tip = if ctx.buffer_dirty {
            "Save changes (Ctrl+S)"
        } else {
            "Save (Ctrl+S)"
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

        // 3. Environment dropdown pill, optional cached chip, and primary Send button.
        let env_popup_id = ui.make_persistent_id(("toolbar_env_menu", ctx.workspace_root));
        let env_open = egui::Popup::is_id_open(ui.ctx(), env_popup_id);
        let env_btn = theme::toolbar_env_button(
            ui,
            ctx.environment_label,
            ctx.selected_environment.is_some(),
            env_open,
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

        if ctx.cached_count > 0 {
            let label = format!("Cached ({})", ctx.cached_count);
            if theme::labeled_icon_button(ui, icons::DATABASE, &label, ctx.show_cached, true, &p)
                .on_hover_text(
                    "In-memory cached responses from # @name requests · cleared on env or workspace switch",
                )
                .clicked()
            {
                action = Some(ToolbarAction::ToggleCached);
            }
        }

        if theme::toolbar_send_button(ui, ctx.can_send, &p)
            .on_hover_text(ctx.send_tooltip)
            .clicked()
        {
            action = Some(ToolbarAction::Send);
        }

        // 4. Right-aligned controls: theme toggle icon button + workspace dropdown chip.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;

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
                    if theme::dropdown_item(
                        ui,
                        icons::FOLDER_OPEN,
                        "Open folder…",
                        Some("Ctrl+O"),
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
