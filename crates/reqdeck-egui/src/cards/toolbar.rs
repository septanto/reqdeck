use super::{CardAction, FileCardState, PendingEdit};
use crate::theme::{self, ButtonTone, Palette, Tip as _};
use eframe::egui;
use std::path::Path;

pub(super) struct CardsToolbarCtx<'a> {
    pub root: Option<&'a Path>,
    pub buffer_path: &'a Path,
    pub total: usize,
    pub has_preamble: bool,
    pub can_create_script: bool,
    pub matching: &'a [usize],
    pub can_expand: bool,
    pub can_collapse: bool,
}

/// Request count or filter on the left, `Add request` and the overflow menu on the right.
pub(super) fn show_cards_toolbar(
    ui: &mut egui::Ui,
    ctx: &CardsToolbarCtx<'_>,
    file_state: &mut FileCardState,
    pending_edits: &mut Vec<PendingEdit>,
    action: &mut Option<CardAction>,
    p: &Palette,
) {
    ui.horizontal(|ui| {
        ui.set_min_height(theme::CONTROL_HEIGHT);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            show_cards_menu(ui, ctx, Some(file_state), action, p);
            if show_add_request_button(ui, p) {
                pending_edits.push(PendingEdit::Append);
            }
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let filtering = !file_state.filter.trim().is_empty();
                if ctx.total <= 1 && !filtering {
                    ui.label(egui::RichText::new("1 request").color(p.weak));
                    return;
                }
                let shown = format!("{} of {}", ctx.matching.len(), ctx.total);
                theme::inline_filter_bar(
                    ui,
                    &mut file_state.filter,
                    theme::FilterBarConfig {
                        id: egui::Id::unique(("card_filter", ctx.root, ctx.buffer_path)),
                        hint: &format!("Filter {} requests", ctx.total),
                        badge: filtering.then_some((shown.as_str(), p.weak, p.subtle_pill_bg())),
                        clear_label: "×",
                        request_focus: false,
                        dismissible: false,
                        width: Some(ui.available_width().clamp(110.0, 300.0)),
                    },
                    p,
                );
            });
        });
    });
}

pub(super) fn show_add_request_button(ui: &mut egui::Ui, p: &Palette) -> bool {
    theme::text_button(ui, "Add request", ButtonTone::Secondary, false, true, p)
        .tip("Add a request at the end of this file", None)
        .clicked()
}

/// `⋯` menu of the request list. `file_state` is `None` while there are no cards to expand.
pub(super) fn show_cards_menu(
    ui: &mut egui::Ui,
    ctx: &CardsToolbarCtx<'_>,
    file_state: Option<&mut FileCardState>,
    action: &mut Option<CardAction>,
    p: &Palette,
) {
    let popup_id = egui::Id::unique("reqdeck_cards_menu");
    theme::more_menu(ui, popup_id, "More request actions", false, p, |ui| {
        if let Some(file_state) = file_state {
            if theme::dropdown_item(ui, "Expand all", None, ctx.can_expand, p).clicked() {
                for &index in ctx.matching {
                    file_state.set_block_expanded(index, true);
                }
                if file_state.filter.trim().is_empty() && ctx.has_preamble {
                    file_state.preamble_expanded = true;
                }
                ui.close();
            }
            if theme::dropdown_item(ui, "Collapse all", None, ctx.can_collapse, p).clicked() {
                for &index in ctx.matching {
                    file_state.set_block_expanded(index, false);
                }
                file_state.preamble_expanded = false;
                ui.close();
            }
            theme::dropdown_divider(ui, p);
        }
        if theme::dropdown_item(ui, "Import cURL…", None, true, p)
            .tip("Paste a cURL command as a request", None)
            .clicked()
        {
            *action = Some(CardAction::OpenImportCurl);
            ui.close();
        }
        if ctx.can_create_script
            && theme::dropdown_item(ui, "Create script…", None, true, p)
                .tip("Add a paired .http.js file with hooks and checks", None)
                .clicked()
        {
            *action = Some(CardAction::CreateScript);
            ui.close();
        }
    });
}
