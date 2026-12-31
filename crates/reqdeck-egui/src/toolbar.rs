use crate::{
    icons,
    theme::{self, ButtonTone, Palette, Tip as _},
    variable_tooltip,
};
use eframe::egui;
use reqdeck_core::env::{VarEntrySummary, VarLayer};
use std::path::{Path, PathBuf};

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

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum VarLayerFilter {
    #[default]
    All,
    Session,
    File,
    Env,
}

impl VarLayerFilter {
    fn matches(self, layer: &VarLayer) -> bool {
        match self {
            Self::All => true,
            Self::Session => matches!(layer, VarLayer::Script),
            Self::File => matches!(layer, VarLayer::File),
            Self::Env => matches!(layer, VarLayer::Environment(_)),
        }
    }
}

fn show_variables_popover(
    ui: &mut egui::Ui,
    ctx: &ToolbarContext<'_>,
    load_variables: &mut dyn FnMut() -> Vec<VarEntrySummary>,
    p: &Palette,
    action: &mut Option<ToolbarAction>,
) {
    let has_workspace = ctx.workspace_root.is_some();
    let popup_id = variables_popup_id();
    if !has_workspace && egui::Popup::is_id_open(ui.ctx(), popup_id) {
        egui::Popup::close_id(ui.ctx(), popup_id);
    }
    let open = has_workspace && egui::Popup::is_id_open(ui.ctx(), popup_id);
    let tip = if has_workspace {
        "Inspect active variables (Session → File @var → Environment)"
    } else {
        "Open a workspace to inspect variables"
    };
    let label = if has_workspace && ctx.variables_count > 0 {
        format!("Variables {}", ctx.variables_count)
    } else {
        "Variables".to_owned()
    };
    let trigger = theme::text_button_accessible(
        ui,
        &label,
        "Variables",
        ButtonTone::Ghost,
        open,
        has_workspace,
        p,
    )
    .tip(tip, None);
    if !has_workspace {
        return;
    }

    let filter_id = ui.make_persistent_id(("vars_inspector_query", ctx.workspace_root));
    let layer_id = ui.make_persistent_id(("vars_inspector_layer", ctx.workspace_root));

    egui::Popup::menu(&trigger)
        .id(popup_id)
        .align(egui::RectAlign::BOTTOM_START)
        .gap(6.0)
        .width(396.0)
        .frame(theme::dropdown_frame(p))
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);

            let variables_entries = load_variables();
            let mut session_count = 0usize;
            let mut file_count = 0usize;
            let mut env_count = 0usize;
            for entry in &variables_entries {
                match entry.winning_layer {
                    VarLayer::Script => session_count += 1,
                    VarLayer::File => file_count += 1,
                    VarLayer::Environment(_) => env_count += 1,
                }
            }
            let total_count = variables_entries.len();

            // Header: title, active env badge, and explicit OS env syntax reminder.
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(6, 2))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Variables").strong().color(p.text));
                        if ctx.selected_environment.is_some() {
                            theme::pill(
                                ui,
                                ctx.environment_label,
                                p.success,
                                p.pill_bg(p.success),
                            );
                        } else {
                            theme::pill(ui, "No env", p.weak, p.subtle_pill_bg());
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new("OS: {{$env.NAME}}")
                                    .monospace()
                                    .small()
                                    .color(p.weak),
                            );
                        });
                    });
                    ui.label(
                        egui::RichText::new("Precedence: Session › File @var › Environment")
                            .small()
                            .color(p.weak),
                    );
                    if let Some(error) = ctx.variables_error {
                        ui.add_space(2.0);
                        ui.label(egui::RichText::new(error).small().color(p.danger));
                    }
                });

            // Search filter + layer filter chips.
            let mut query = ui
                .ctx()
                .data(|d| d.get_temp::<String>(filter_id).unwrap_or_default());
            let mut layer_filter = ui
                .ctx()
                .data(|d| d.get_temp::<VarLayerFilter>(layer_id).unwrap_or_default());

            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(6, 2))
                .show(ui, |ui| {
                    theme::inline_filter_bar(
                        ui,
                        &mut query,
                        theme::FilterBarConfig {
                            id: filter_id.with("input"),
                            hint: "Filter variables…",
                            badge: None,
                            clear_label: "Clear filter",
                            request_focus: false,
                            dismissible: false,
                            width: None,
                        },
                        p,
                    );
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let chips = [
                            (VarLayerFilter::All, "All", total_count),
                            (VarLayerFilter::Session, "Session", session_count),
                            (VarLayerFilter::File, "File", file_count),
                            (VarLayerFilter::Env, "Env", env_count),
                        ];
                        for (kind, label, count) in chips {
                            let selected = layer_filter == kind;
                            if var_filter_chip(ui, label, count, selected, p).clicked() {
                                layer_filter = kind;
                            }
                        }
                    });
                });

            ui.ctx().data_mut(|d| {
                d.insert_temp(filter_id, query.clone());
                d.insert_temp(layer_id, layer_filter);
            });

            theme::dropdown_divider(ui, p);

            let needle = query.trim().to_ascii_lowercase();
            let filtered: Vec<&VarEntrySummary> = variables_entries
                .iter()
                .filter(|entry| layer_filter.matches(&entry.winning_layer))
                .filter(|entry| {
                    needle.is_empty()
                        || entry.name.to_ascii_lowercase().contains(&needle)
                        || entry
                            .value
                            .as_deref()
                            .is_some_and(|v| v.to_ascii_lowercase().contains(&needle))
                })
                .collect();

            egui::ScrollArea::vertical()
                .id_salt("variables_inspector_list")
                .max_height(300.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if variables_entries.is_empty() {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(8, 10))
                            .show(ui, |ui| {
                                if ctx.variables_error.is_some() {
                                    ui.label(
                                        egui::RichText::new("Unable to load variables")
                                            .small()
                                            .strong()
                                            .color(p.weak),
                                    );
                                    ui.label(
                                        egui::RichText::new(
                                            "Fix the environment file error above to inspect active variables.",
                                        )
                                        .small()
                                        .color(p.weak),
                                    );
                                } else {
                                    ui.label(
                                        egui::RichText::new("No active variables")
                                            .small()
                                            .strong()
                                            .color(p.weak),
                                    );
                                    ui.label(
                                        egui::RichText::new(
                                            "Define @var in a .http file, select an env/*.env file, or call vars.set() in a script.",
                                        )
                                        .small()
                                        .color(p.weak),
                                    );
                                }
                            });
                    } else if filtered.is_empty() {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(8, 10))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new("No variables match the current filter.")
                                        .small()
                                        .color(p.weak),
                                );
                            });
                    } else {
                        for entry in &filtered {
                            show_variable_inspector_row(ui, entry, p, action);
                        }
                    }
                });

            theme::dropdown_divider(ui, p);
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(6, 2))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if session_count > 0
                            && ui
                                .add(theme::danger(p, "Clear session vars"))
                                .on_hover_text("Remove all in-memory script session variables")
                                .clicked()
                        {
                            *action = Some(ToolbarAction::ClearScriptVars);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Close").clicked() {
                                ui.close();
                            }
                        });
                    });
                });
        });
}

fn var_filter_chip(
    ui: &mut egui::Ui,
    label: &str,
    count: usize,
    selected: bool,
    p: &Palette,
) -> egui::Response {
    let display = format!("{label} ({count})");
    let font = egui::FontId::proportional(11.0);
    let fg = if selected { p.accent } else { p.weak };
    let text_galley = ui.painter().layout_no_wrap(display, font, fg);
    let pad = egui::vec2(7.0, 3.0);
    let size = text_galley.size() + pad * 2.0;
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let bg = if selected {
        p.active_tint(p.accent)
    } else if response.hovered() {
        p.surface_hover()
    } else {
        p.subtle_pill_bg()
    };
    let stroke = if selected {
        egui::Stroke::new(1.0, p.tint(p.accent, if p.dark { 130 } else { 110 }))
    } else {
        egui::Stroke::NONE
    };
    let radius = egui::CornerRadius::same(5);
    ui.painter()
        .rect(rect, radius, bg, stroke, egui::StrokeKind::Inside);
    theme::paint_focus_ring(ui.painter(), rect, radius, &response, p);
    ui.painter()
        .galley(rect.center() - text_galley.size() / 2.0, text_galley, fg);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
    });
    response
}

fn show_value_preview(
    ui: &mut egui::Ui,
    value: Option<&str>,
    text_color: egui::Color32,
    hover_long: bool,
    p: &Palette,
) {
    match value {
        None => {
            ui.label(
                egui::RichText::new(format!("{}  masked", variable_tooltip::MASK))
                    .monospace()
                    .small()
                    .color(p.weak),
            );
        }
        Some("") => {
            ui.label(
                egui::RichText::new("⟨empty⟩")
                    .monospace()
                    .small()
                    .color(p.weak),
            );
        }
        Some(val) => {
            let preview = variable_tooltip::value_preview(val);
            let resp = ui.add(
                egui::Label::new(
                    egui::RichText::new(&preview)
                        .monospace()
                        .small()
                        .color(text_color),
                )
                .truncate(),
            );
            if hover_long && (preview != val || val.len() > 40) {
                resp.on_hover_text(&preview);
            }
        }
    }
}

fn layer_badge_spec(layer: &VarLayer, p: &Palette) -> (&'static str, egui::Color32, egui::Color32) {
    match layer {
        VarLayer::Script => ("Session", p.accent, p.pill_bg(p.accent)),
        VarLayer::File => ("File", p.text, p.subtle_pill_bg()),
        VarLayer::Environment(_) => ("Env", p.success, p.pill_bg(p.success)),
    }
}

fn show_variable_inspector_row(
    ui: &mut egui::Ui,
    entry: &VarEntrySummary,
    p: &Palette,
    action: &mut Option<ToolbarAction>,
) {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(6, 4))
        .corner_radius(5)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if entry.winning_layer == VarLayer::Script
                        && theme::danger_icon_button(
                            ui,
                            icons::X,
                            &format!("Remove {}", entry.name),
                            egui::Vec2::splat(18.0),
                            p,
                        )
                        .on_hover_text(format!("Remove session variable {}", entry.name))
                        .clicked()
                    {
                        *action = Some(ToolbarAction::RemoveScriptVar(entry.name.clone()));
                    }
                    let (badge, fg, bg) = layer_badge_spec(&entry.winning_layer, p);
                    theme::pill(ui, badge, fg, bg);
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&entry.name)
                                    .monospace()
                                    .small()
                                    .strong()
                                    .color(p.text),
                            )
                            .truncate(),
                        );
                    });
                });
            });

            ui.horizontal(|ui| {
                let show_raw_pill =
                    entry.value.as_deref().is_some_and(|v| !v.is_empty()) && !entry.expanded;
                if show_raw_pill {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        theme::pill(ui, "raw", p.warning, p.pill_bg(p.warning));
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            show_value_preview(ui, entry.value.as_deref(), p.weak, true, p);
                        });
                    });
                } else {
                    show_value_preview(ui, entry.value.as_deref(), p.weak, true, p);
                }
            });

            if !entry.overrides.is_empty() {
                let overridden = entry
                    .overrides
                    .iter()
                    .map(VarLayer::short_label)
                    .collect::<Vec<_>>()
                    .join(", ");
                ui.label(
                    egui::RichText::new(format!("Overrides {overridden}"))
                        .small()
                        .color(p.weak),
                );
            }
        });
}

fn show_session_popover(
    ui: &mut egui::Ui,
    ctx: &ToolbarContext<'_>,
    p: &Palette,
    action: &mut Option<ToolbarAction>,
) {
    let session_popup_id = session_popup_id();
    let total_session = ctx.session_count;
    if total_session == 0 {
        if egui::Popup::is_id_open(ui.ctx(), session_popup_id) {
            egui::Popup::close_id(ui.ctx(), session_popup_id);
        }
        return;
    }

    let label = format!("Session {total_session}");
    let session_open = egui::Popup::is_id_open(ui.ctx(), session_popup_id);
    let session_btn = theme::text_button(ui, &label, ButtonTone::Ghost, session_open, true, p).tip(
        "Script variables and named responses, kept in memory only",
        None,
    );
    egui::Popup::menu(&session_btn)
        .id(session_popup_id)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(6.0)
        .width(320.0)
        .frame(theme::dropdown_frame(p))
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
            egui::ScrollArea::vertical()
                .id_salt("session_items_list")
                .max_height(280.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if !ctx.script_vars.is_empty() {
                        theme::dropdown_section(ui, "Script variables", p);
                        for row in ctx.script_vars {
                            show_script_var_row(ui, ctx, row, total_session, p, action);
                        }
                        if !ctx.cached_entries.is_empty() {
                            theme::dropdown_divider(ui, p);
                        }
                    }

                    if !ctx.cached_entries.is_empty() {
                        theme::dropdown_section(ui, "Cached responses", p);
                        for (path, id, status) in ctx.cached_entries {
                            show_cached_response_row(
                                ui,
                                path,
                                id,
                                *status,
                                total_session,
                                p,
                                action,
                            );
                        }
                    }
                });
            theme::dropdown_divider(ui, p);
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(6, 2))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if ui.add(theme::danger(p, "Clear all")).clicked() {
                            ui.ctx().data_mut(|d| {
                                for row in ctx.script_vars {
                                    let reveal_id = script_var_reveal_id(ctx, &row.name);
                                    d.remove_temp::<bool>(reveal_id);
                                }
                            });
                            *action = Some(ToolbarAction::ClearAllSession);
                            ui.close();
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Close").clicked() {
                                ui.close();
                            }
                        });
                    });
                });
        });
}

fn script_var_reveal_id(ctx: &ToolbarContext<'_>, name: &str) -> egui::Id {
    egui::Id::unique((
        "reveal_script_var",
        ctx.workspace_root,
        ctx.selected_environment,
        name,
    ))
}

fn show_script_var_row(
    ui: &mut egui::Ui,
    ctx: &ToolbarContext<'_>,
    row: &ScriptVarRow,
    total_session: usize,
    p: &Palette,
    action: &mut Option<ToolbarAction>,
) {
    let reveal_id = script_var_reveal_id(ctx, &row.name);
    let revealed = row.value.is_some()
        && ui
            .ctx()
            .data(|d| d.get_temp::<bool>(reveal_id).unwrap_or(false));
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::danger_icon_button(
                        ui,
                        icons::X,
                        &format!("Remove {}", row.name),
                        egui::Vec2::splat(20.0),
                        p,
                    )
                    .on_hover_text(format!("Remove variable {}", row.name))
                    .clicked()
                    {
                        ui.ctx().data_mut(|d| {
                            d.remove_temp::<bool>(reveal_id);
                        });
                        *action = Some(ToolbarAction::RemoveScriptVar(row.name.clone()));
                        if total_session == 1 {
                            ui.close();
                        }
                    }
                    if row.value.is_some()
                        && ui
                            .small_button(if revealed { "Hide" } else { "Show" })
                            .on_hover_text("Reveal or mask value")
                            .clicked()
                    {
                        ui.ctx().data_mut(|d| {
                            d.insert_temp(reveal_id, !revealed);
                        });
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(&row.name)
                                .monospace()
                                .small()
                                .strong()
                                .color(p.text),
                        );
                        let shown_val = if revealed {
                            row.value.as_deref().unwrap_or(variable_tooltip::MASK)
                        } else {
                            variable_tooltip::MASK
                        };
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(shown_val)
                                    .monospace()
                                    .small()
                                    .color(p.weak),
                            )
                            .truncate(),
                        );
                    });
                });
            });
        });
}

fn show_cached_response_row(
    ui: &mut egui::Ui,
    path: &Path,
    id: &str,
    status: u16,
    total_session: usize,
    p: &Palette,
    action: &mut Option<ToolbarAction>,
) {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let color = theme::status_color(status, p);
                theme::pill(ui, status.to_string(), color, p.pill_bg(color));
                let label = format!("{}#{id}", reqdeck_core::fs_safe::format_posix_path(path));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::danger_icon_button(
                        ui,
                        icons::X,
                        &format!("Remove @{id}"),
                        egui::Vec2::splat(20.0),
                        p,
                    )
                    .on_hover_text(format!("Remove cached @{id}"))
                    .clicked()
                    {
                        *action = Some(ToolbarAction::RemoveCached(
                            path.to_path_buf(),
                            id.to_owned(),
                        ));
                        if total_session == 1 {
                            ui.close();
                        }
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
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
                    });
                });
            });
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
        show_revoke_script_trust_item_raw(ui, workspace_trusted, p, action);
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

fn show_revoke_script_trust_item_raw(
    ui: &mut egui::Ui,
    workspace_trusted: bool,
    p: &Palette,
    action: &mut Option<ToolbarAction>,
) {
    if workspace_trusted
        && theme::dropdown_warning_item(ui, "Revoke script trust", p)
            .on_hover_text("Require confirmation again before running scripts in this workspace")
            .clicked()
    {
        *action = Some(ToolbarAction::RevokeScriptTrust);
        ui.close();
    }
}
