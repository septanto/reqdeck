use super::{BlockId, CardAction, RenameState};
use crate::{
    icons,
    theme::{self, Palette},
};
use eframe::egui;
use reqdeck_core::parser::RequestBlock;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

pub(super) struct CardHeaderParams<'a> {
    pub root: Option<&'a Path>,
    pub buffer_path: &'a Path,
    pub index: usize,
    pub block_id: BlockId,
    pub block: &'a RequestBlock,
    pub is_active: bool,
    pub is_expanded: bool,
    pub is_sending: bool,
    pub any_sending: bool,
    pub is_pinned: bool,
    pub is_renaming: bool,
    pub send_btn_size: egui::Vec2,
    pub cached_responses: &'a BTreeSet<(PathBuf, String)>,
    pub now: f64,
    pub renaming: &'a mut Option<RenameState>,
    pub last_title_click: &'a mut Option<(PathBuf, BlockId, f64, egui::Pos2)>,
}

#[derive(Default)]
pub(super) struct CardHeaderOutcome {
    pub action: Option<CardAction>,
    pub toggled: bool,
    pub start_rename: bool,
    pub commit_rename: bool,
    pub cancel_rename: bool,
}

pub(super) fn show_card_header(
    ui: &mut egui::Ui,
    p: &Palette,
    params: CardHeaderParams<'_>,
) -> CardHeaderOutcome {
    let CardHeaderParams {
        root,
        buffer_path,
        index,
        block_id,
        block,
        is_active,
        is_expanded,
        is_sending,
        any_sending,
        is_pinned,
        is_renaming,
        send_btn_size,
        cached_responses,
        now,
        renaming,
        last_title_click,
    } = params;

    let mut out = CardHeaderOutcome::default();
    let mut title_click_pos: Option<egui::Pos2> = None;
    let mut non_title_click_pos: Option<egui::Pos2> = None;

    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            if is_sending {
                ui.allocate_ui_with_layout(
                    send_btn_size,
                    egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                    |ui| {
                        ui.spinner().on_hover_text("Sending request…");
                    },
                );
            } else {
                let send_resp = if is_active || is_expanded {
                    theme::accent_labeled_icon_button(ui, icons::SEND, "Send", !any_sending, p)
                } else {
                    theme::labeled_icon_button(ui, icons::SEND, "Send", false, !any_sending, p)
                };
                if send_resp
                    .on_hover_text("Send this request · saves first")
                    .clicked()
                {
                    out.action = Some(CardAction::Send(index));
                }
            }

            if theme::toolbar_icon_button(
                ui,
                icons::PIN,
                if is_pinned { "Pinned" } else { "Pin" },
                is_pinned,
                true,
                None,
                p,
            )
            .on_hover_text(if is_pinned {
                "Unpin this request from sidebar"
            } else {
                "Pin this request to sidebar"
            })
            .clicked()
            {
                out.action = Some(CardAction::TogglePin(index));
            }

            let can_copy_curl = block.request.is_ok();
            let curl_popup_id =
                ui.make_persistent_id(("card_curl_menu", root, buffer_path, block_id));
            let curl_open = can_copy_curl && egui::Popup::is_id_open(ui.ctx(), curl_popup_id);
            let curl_btn = theme::toolbar_icon_button(
                ui,
                icons::COPY,
                "Copy as cURL",
                curl_open,
                can_copy_curl,
                None,
                p,
            )
            .on_hover_text(if can_copy_curl {
                "Copy request as cURL"
            } else {
                "Fix request syntax before copying as cURL"
            });
            if can_copy_curl {
                egui::Popup::menu(&curl_btn)
                    .id(curl_popup_id)
                    .align(egui::RectAlign::BOTTOM_END)
                    .gap(4.0)
                    .width(220.0)
                    .frame(theme::dropdown_frame(p))
                    .show(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 2.0);
                        if theme::dropdown_item(
                            ui,
                            icons::COPY,
                            "Copy as cURL",
                            None,
                            true,
                            None,
                            p,
                        )
                        .on_hover_text("Keep {{variable}} placeholders as-is")
                        .clicked()
                        {
                            out.action = Some(CardAction::CopyCurl {
                                index,
                                resolve: false,
                            });
                            ui.close();
                        }
                        if theme::dropdown_item(
                            ui,
                            icons::COPY,
                            "Copy as cURL (resolved)",
                            None,
                            true,
                            None,
                            p,
                        )
                        .on_hover_text("Expand variables, $env, response refs, and <@ templates")
                        .clicked()
                        {
                            out.action = Some(CardAction::CopyCurl {
                                index,
                                resolve: true,
                            });
                            ui.close();
                        }
                    });
            }

            ui.add_space(4.0);

            let header_bg_idx = ui.painter().add(egui::Shape::Noop);
            let header_sense = if is_renaming {
                egui::Sense::hover()
            } else {
                egui::Sense::click()
            };
            let header_scope = ui.scope_builder(
                egui::UiBuilder::new()
                    .id_salt(("card_header", root, buffer_path, block_id))
                    .sense(header_sense),
                |ui| {
                    ui.set_min_size(egui::vec2(ui.available_width().max(1.0), 26.0));
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 7.0;
                        let chevron = if is_expanded {
                            icons::CHEVRON_DOWN
                        } else {
                            icons::CHEVRON_RIGHT
                        };
                        ui.add(
                            egui::Label::new(
                                icons::rich(ui.ctx(), chevron).size(12.0).color(p.weak),
                            )
                            .selectable(false),
                        );

                        if !is_expanded || block.request.is_err() {
                            let pill_resp = match &block.request {
                                Ok(req) => theme::method_pill(ui, &req.method, p),
                                Err(err) => theme::error_pill(ui, p).on_hover_text(err),
                            };
                            if pill_resp.clicked() {
                                out.toggled = true;
                                non_title_click_pos = pill_resp
                                    .interact_pointer_pos()
                                    .or(Some(pill_resp.rect.center()));
                            }
                            attach_card_context_menu(
                                &pill_resp,
                                index,
                                is_expanded,
                                block.request.is_ok(),
                                &mut out.toggled,
                                &mut out.start_rename,
                                &mut out.action,
                            );
                        }

                        if is_renaming {
                            if let Some(rename) = renaming.as_mut() {
                                let rename_id =
                                    egui::Id::unique(("card_rename", root, buffer_path, block_id));
                                match show_inline_rename_field(ui, rename_id, rename, p) {
                                    RenameOutcome::None => {}
                                    RenameOutcome::Commit => out.commit_rename = true,
                                    RenameOutcome::Cancel => out.cancel_rename = true,
                                }
                            }
                        } else {
                            let title_resp = ui
                                .add(
                                    egui::Label::new(
                                        egui::RichText::new(&block.name).strong().color(p.text),
                                    )
                                    .selectable(false)
                                    .sense(egui::Sense::click()),
                                )
                                .on_hover_text("Double-click to rename");
                            if title_resp.double_clicked() || title_resp.triple_clicked() {
                                out.toggled = true;
                                out.start_rename = true;
                                *last_title_click = None;
                            } else if title_resp.clicked() {
                                out.toggled = true;
                                title_click_pos = title_resp
                                    .interact_pointer_pos()
                                    .or(Some(title_resp.rect.center()));
                            }
                            attach_card_context_menu(
                                &title_resp,
                                index,
                                is_expanded,
                                block.request.is_ok(),
                                &mut out.toggled,
                                &mut out.start_rename,
                                &mut out.action,
                            );
                        }

                        if let Some(request_id) = &block.request_id {
                            let is_cached = cached_responses
                                .iter()
                                .any(|(path, id)| path == buffer_path && id == request_id);
                            let (fg, bg, tip) = if is_cached {
                                (
                                    p.success,
                                    p.pill_bg(p.success),
                                    format!(
                                        "Named request @{request_id} · response cached in memory"
                                    ),
                                )
                            } else {
                                (
                                    p.weak,
                                    p.widget,
                                    format!("Named request @{request_id} · run to cache response"),
                                )
                            };
                            let id_resp =
                                theme::clickable_pill(ui, format!("@{request_id}"), fg, bg)
                                    .on_hover_text(tip);
                            if id_resp.clicked() {
                                out.toggled = true;
                                non_title_click_pos = id_resp
                                    .interact_pointer_pos()
                                    .or(Some(id_resp.rect.center()));
                            }
                            attach_card_context_menu(
                                &id_resp,
                                index,
                                is_expanded,
                                block.request.is_ok(),
                                &mut out.toggled,
                                &mut out.start_rename,
                                &mut out.action,
                            );
                        }

                        if !is_expanded || block.request.is_err() {
                            match &block.request {
                                Ok(req) => {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&req.url)
                                                .monospace()
                                                .small()
                                                .color(p.weak),
                                        )
                                        .selectable(false)
                                        .truncate(),
                                    )
                                    .on_hover_text(&req.url);
                                }
                                Err(err) => {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(err).small().color(p.danger),
                                        )
                                        .selectable(false)
                                        .truncate(),
                                    )
                                    .on_hover_text(err);
                                }
                            }
                        }
                    });
                },
            );

            let header_resp = header_scope.response;
            let header_rect = header_resp.rect.expand2(egui::vec2(4.0, 1.0));
            if !is_renaming {
                if header_resp.hovered() {
                    ui.painter().set(
                        header_bg_idx,
                        egui::Shape::rect_filled(
                            header_rect,
                            egui::CornerRadius::same(6),
                            p.subtle_hover_bg(),
                        ),
                    );
                }
                theme::paint_focus_ring(
                    ui.painter(),
                    header_rect,
                    egui::CornerRadius::same(6),
                    &header_resp,
                    p,
                );
                if header_resp.clicked() {
                    out.toggled = true;
                    non_title_click_pos = header_resp
                        .interact_pointer_pos()
                        .or(Some(header_resp.rect.center()));
                }
                attach_card_context_menu(
                    &header_resp,
                    index,
                    is_expanded,
                    block.request.is_ok(),
                    &mut out.toggled,
                    &mut out.start_rename,
                    &mut out.action,
                );
            }
        });
    });

    // Double-click-to-rename requires the gesture to start on the title label and either land on
    // the title again or at the exact same spot where the title was before click 1 shifted it.
    if let Some(pos) = title_click_pos {
        let is_second_title_click =
            last_title_click
                .as_ref()
                .is_some_and(|(path, id, prev_time, _)| {
                    path == buffer_path && *id == block_id && (now - prev_time) <= 0.35
                });
        if is_second_title_click {
            out.start_rename = true;
            *last_title_click = None;
        } else {
            *last_title_click = Some((buffer_path.to_path_buf(), block_id, now, pos));
        }
    } else if let Some(pos) = non_title_click_pos {
        let same_spot_after_title =
            last_title_click
                .as_ref()
                .is_some_and(|(path, id, prev_time, prev_pos)| {
                    path == buffer_path
                        && *id == block_id
                        && (now - prev_time) <= 0.35
                        && pos.distance(*prev_pos) <= 6.0
                });
        if same_spot_after_title {
            out.start_rename = true;
        }
        *last_title_click = None;
    }

    out
}

enum RenameOutcome {
    None,
    Commit,
    Cancel,
}

fn show_inline_rename_field(
    ui: &mut egui::Ui,
    rename_id: egui::Id,
    rename: &mut RenameState,
    p: &Palette,
) -> RenameOutcome {
    let escape_pressed = ui.input(|i| i.key_pressed(egui::Key::Escape));
    let enter_pressed = ui.input(|i| i.key_pressed(egui::Key::Enter));
    let max_width = ui.available_width().max(80.0);
    let desired_width = (max_width * 0.6).clamp(140.0, 260.0).min(max_width);
    let mut output = theme::inline_input_frame(p, true)
        .show(ui, |ui| {
            egui::TextEdit::singleline(&mut rename.draft)
                .id(rename_id)
                .frame(egui::Frame::NONE)
                .hint_text("Request title…")
                .desired_width((desired_width - 14.0).max(66.0))
                .show(ui)
        })
        .inner;
    let just_focused = rename.needs_focus;
    if rename.needs_focus {
        output.response.request_focus();
        let len = rename.draft.chars().count();
        output
            .state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(len),
            )));
        output.state.store(ui.ctx(), output.response.id);
        rename.needs_focus = false;
    }
    if !just_focused {
        if escape_pressed {
            return RenameOutcome::Cancel;
        } else if output.response.lost_focus() || (output.response.has_focus() && enter_pressed) {
            return RenameOutcome::Commit;
        }
    }
    RenameOutcome::None
}

fn attach_card_context_menu(
    response: &egui::Response,
    index: usize,
    is_expanded: bool,
    can_copy_curl: bool,
    toggled: &mut bool,
    start_rename: &mut bool,
    action: &mut Option<CardAction>,
) {
    response.context_menu(|ui| {
        if ui.button("Rename").clicked() {
            *start_rename = true;
            ui.close();
        }
        let toggle_label = if is_expanded { "Collapse" } else { "Expand" };
        if ui.button(toggle_label).clicked() {
            *toggled = true;
            ui.close();
        }
        if can_copy_curl {
            ui.separator();
            if ui.button("Copy as cURL").clicked() {
                *action = Some(CardAction::CopyCurl {
                    index,
                    resolve: false,
                });
                ui.close();
            }
            if ui.button("Copy as cURL (resolved)").clicked() {
                *action = Some(CardAction::CopyCurl {
                    index,
                    resolve: true,
                });
                ui.close();
            }
        }
    });
}
