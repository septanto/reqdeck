use super::{ToolbarAction, ToolbarContext, variables_popup_id};
use crate::{
    icons,
    theme::{self, ButtonTone, Palette, Tip as _},
    variable_tooltip,
};
use eframe::egui;
use reqdeck_core::env::{VarEntrySummary, VarLayer};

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

pub(super) fn show_variables_popover(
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
