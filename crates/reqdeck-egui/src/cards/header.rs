use super::{BlockId, CardAction, RenameState};
use crate::{
    icons,
    theme::{self, ButtonTone, Palette, Tip as _},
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
        cached_responses,
        now,
        renaming,
        last_title_click,
    } = params;

    let mut out = CardHeaderOutcome::default();
    let mut title_click_pos: Option<egui::Pos2> = None;
    let mut non_title_click_pos: Option<egui::Pos2> = None;
    let menu_state = CardMenuState {
        index,
        is_expanded,
        can_copy_curl: block.request.is_ok(),
    };

    ui.horizontal(|ui| {
        ui.set_min_height(theme::CONTROL_HEIGHT);
        // Copy and pin stay out of the way on cards that are neither active nor under the pointer.
        let row = egui::Rect::from_min_size(
            ui.max_rect().min,
            egui::vec2(ui.available_width(), theme::CONTROL_HEIGHT),
        );
        let revealed = is_active || is_expanded || ui.rect_contains_pointer(row.expand(8.0));

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if is_sending {
                let (rect, response) = ui.allocate_exact_size(
                    theme::text_button_size(ui, "Send"),
                    egui::Sense::hover(),
                );
                let spinner = egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(16.0));
                ui.put(spinner, egui::Spinner::new().size(16.0));
                response.tip("Sending request…", None);
            } else {
                let tone = if is_active {
                    ButtonTone::Primary
                } else if is_expanded {
                    ButtonTone::Secondary
                } else {
                    ButtonTone::Ghost
                };
                let shortcut = theme::shortcut_label("Enter");
                if theme::text_button(ui, "Send", tone, false, !any_sending, p)
                    .tip("Send this request", is_active.then_some(shortcut.as_str()))
                    .clicked()
                {
                    out.action = Some(CardAction::Send(index));
                }
            }

            if theme::quiet_icon_button(
                ui,
                icons::PIN,
                if is_pinned { "Pinned" } else { "Pin" },
                is_pinned,
                true,
                revealed,
                p,
            )
            .tip(
                if is_pinned {
                    "Unpin from sidebar"
                } else {
                    "Pin to sidebar"
                },
                None,
            )
            .clicked()
            {
                out.action = Some(CardAction::TogglePin(index));
            }

            show_copy_menu(ui, &("card_curl_menu", root, buffer_path, block_id), menu_state, revealed, &mut out, p);
            ui.add_space(4.0);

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
                    ui.set_min_size(egui::vec2(
                        ui.available_width().max(1.0),
                        theme::CONTROL_HEIGHT,
                    ));
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let chevron = if is_expanded {
                            icons::CHEVRON_DOWN
                        } else {
                            icons::CHEVRON_RIGHT
                        };
                        ui.add(
                            egui::Label::new(
                                icons::rich(ui.ctx(), chevron).size(16.0).color(p.weak),
                            )
                            .selectable(false),
                        );

                        if !is_expanded || block.request.is_err() {
                            let method = block.request.as_ref().ok().map(|req| req.method.as_str());
                            let method_resp = theme::method_text(ui, method, 48.0, p);
                            if method_resp.clicked() {
                                out.toggled = true;
                                non_title_click_pos = click_pos(&method_resp);
                            }
                            menu_state.attach(&method_resp, &mut out);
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
                            let size = if is_expanded { 15.0 } else { 13.0 };
                            let title_resp = ui
                                .add(
                                    egui::Label::new(
                                        egui::RichText::new(&block.name).size(size).color(p.text),
                                    )
                                    .selectable(false)
                                    .truncate()
                                    .sense(egui::Sense::click()),
                                )
                                .tip("Double-click to rename", None);
                            if title_resp.double_clicked() || title_resp.triple_clicked() {
                                out.toggled = true;
                                out.start_rename = true;
                                *last_title_click = None;
                            } else if title_resp.clicked() {
                                out.toggled = true;
                                title_click_pos = click_pos(&title_resp);
                            }
                            menu_state.attach(&title_resp, &mut out);
                        }

                        // The path identifies a collapsed card; the @name id only matters once open.
                        if is_expanded && let Some(request_id) = &block.request_id {
                            let is_cached = cached_responses
                                .iter()
                                .any(|(path, id)| path == buffer_path && id == request_id);
                            let tip = if is_cached {
                                "Other requests can use this response. It is cached for this session."
                            } else {
                                "Send this request to use its response in other requests."
                            };
                            let id_resp = ui
                                .add(
                                    egui::Label::new(
                                        egui::RichText::new(format!("@{request_id}"))
                                            .small()
                                            .color(p.weak),
                                    )
                                    .selectable(false)
                                    .truncate()
                                    .sense(egui::Sense::click()),
                                )
                                .tip(tip, None);
                            if id_resp.clicked() {
                                out.toggled = true;
                                non_title_click_pos = click_pos(&id_resp);
                            }
                            menu_state.attach(&id_resp, &mut out);
                        }

                        match &block.request {
                            Ok(req) if !is_expanded => {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(display_path(&req.url))
                                            .monospace()
                                            .size(11.0)
                                            .color(p.weak),
                                    )
                                    .selectable(false)
                                    .truncate(),
                                )
                                .tip(&req.url, None);
                            }
                            Ok(_) => {}
                            Err(err) => {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(err).small().color(p.danger),
                                    )
                                    .selectable(false)
                                    .truncate(),
                                )
                                .tip(err, None);
                            }
                        }
                    });
                },
            );

            let header_resp = header_scope.response;
            if !is_renaming {
                theme::paint_focus_ring(
                    ui.painter(),
                    header_resp.rect.expand2(egui::vec2(4.0, 1.0)),
                    egui::CornerRadius::same(6),
                    &header_resp,
                    p,
                );
                if header_resp.clicked() {
                    out.toggled = true;
                    non_title_click_pos = click_pos(&header_resp);
                }
                menu_state.attach(&header_resp, &mut out);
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

fn click_pos(response: &egui::Response) -> Option<egui::Pos2> {
    response
        .interact_pointer_pos()
        .or(Some(response.rect.center()))
}

/// URL without a leading `{{baseUrl}}`-style placeholder, which is the same on every card.
fn display_path(url: &str) -> &str {
    url.strip_prefix("{{")
        .and_then(|rest| rest.split_once("}}"))
        .map(|(_, path)| path)
        .filter(|path| path.starts_with('/'))
        .unwrap_or(url)
}

/// Copy button whose menu exports the request as cURL.
fn show_copy_menu(
    ui: &mut egui::Ui,
    popup_salt: &(&str, Option<&Path>, &Path, BlockId),
    state: CardMenuState,
    revealed: bool,
    out: &mut CardHeaderOutcome,
    p: &Palette,
) {
    let popup_id = ui.make_persistent_id(popup_salt);
    let open = state.can_copy_curl && egui::Popup::is_id_open(ui.ctx(), popup_id);
    let button = theme::quiet_icon_button(
        ui,
        icons::COPY,
        "Copy as cURL",
        open,
        state.can_copy_curl,
        revealed,
        p,
    )
    .tip(
        if state.can_copy_curl {
            "Copy as cURL"
        } else {
            "Fix the request before copying it as cURL"
        },
        None,
    );
    if !state.can_copy_curl {
        return;
    }
    egui::Popup::menu(&button)
        .id(popup_id)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(6.0)
        .width(220.0)
        .frame(theme::dropdown_frame(p))
        .show(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
            for (label, tip, resolve) in [
                ("Copy as cURL", "Keep {{variables}} as written", false),
                (
                    "Copy as cURL with values",
                    "Fill in variables. The result may contain secrets.",
                    true,
                ),
            ] {
                if theme::dropdown_item(ui, label, None, true, p)
                    .tip(tip, None)
                    .clicked()
                {
                    out.action = Some(CardAction::CopyCurl {
                        index: state.index,
                        resolve,
                    });
                    ui.close();
                }
            }
        });
}

/// What the right-click menu shared by every part of a card header needs to know.
#[derive(Clone, Copy)]
struct CardMenuState {
    index: usize,
    is_expanded: bool,
    can_copy_curl: bool,
}

impl CardMenuState {
    fn attach(self, response: &egui::Response, out: &mut CardHeaderOutcome) {
        response.context_menu(|ui| {
            if ui.button("Rename").clicked() {
                out.start_rename = true;
                ui.close();
            }
            let toggle_label = if self.is_expanded {
                "Collapse"
            } else {
                "Expand"
            };
            if ui.button(toggle_label).clicked() {
                out.toggled = true;
                ui.close();
            }
            if self.can_copy_curl {
                ui.separator();
                for (label, resolve) in
                    [("Copy as cURL", false), ("Copy as cURL with values", true)]
                {
                    if ui.button(label).clicked() {
                        out.action = Some(CardAction::CopyCurl {
                            index: self.index,
                            resolve,
                        });
                        ui.close();
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::display_path;

    #[test]
    fn display_path_drops_only_a_leading_placeholder_followed_by_a_path() {
        assert_eq!(display_path("{{baseUrl}}/groups/{{id}}"), "/groups/{{id}}");
        assert_eq!(display_path("https://{{host}}/a"), "https://{{host}}/a");
        assert_eq!(display_path("{{url}}"), "{{url}}");
        assert_eq!(display_path("{{host}}:80/a"), "{{host}}:80/a");
    }
}
