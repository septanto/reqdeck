use super::{ScriptVarRow, ToolbarAction, ToolbarContext, session_popup_id};
use crate::{
    icons,
    theme::{self, ButtonTone, Palette, Tip as _},
    variable_tooltip,
};
use eframe::egui;
use std::path::Path;

pub(super) fn show_session_popover(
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
