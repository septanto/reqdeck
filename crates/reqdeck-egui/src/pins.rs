use crate::{
    explorer::{ROW_GAP, ROW_HEIGHT},
    icons,
    theme::{self, Palette},
};
use eframe::egui;
use reqdeck_core::state::PinnedRequest;
use std::path::Path;

pub enum PinSidebarAction {
    Jump(usize),
    Unpin(usize),
    MoveUp(usize),
    MoveDown(usize),
}

pub fn show(
    ui: &mut egui::Ui,
    pins: &[PinnedRequest],
    active: Option<(&Path, usize)>,
) -> Option<PinSidebarAction> {
    if pins.is_empty() {
        return None;
    }

    let p = Palette::of(ui.ctx());
    let mut action = None;

    let open_id = egui::Id::unique("pinned_requests_open");
    let mut is_open = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(open_id).unwrap_or(true));

    let header_label = format!("Pinned ({})", pins.len());
    let header_width = ui.available_width().max(1.0);
    let (header_rect, header_resp) =
        ui.allocate_exact_size(egui::vec2(header_width, ROW_HEIGHT), egui::Sense::click());
    if header_resp.hovered() {
        ui.painter().rect_filled(
            header_rect,
            egui::CornerRadius::same(5),
            p.tint(p.text, if p.dark { 14 } else { 10 }),
        );
    }
    theme::paint_focus_ring(
        ui.painter(),
        header_rect,
        egui::CornerRadius::same(5),
        &header_resp,
        &p,
    );

    let chevron = if is_open {
        icons::CHEVRON_DOWN
    } else {
        icons::CHEVRON_RIGHT
    };
    let chevron_font = icons::font(ui.ctx(), 16.0);
    let chevron_galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(chevron.to_owned(), chevron_font, p.weak));
    ui.painter().galley(
        egui::pos2(
            header_rect.left() + 4.0,
            header_rect.center().y - chevron_galley.size().y / 2.0,
        ),
        chevron_galley,
        p.weak,
    );

    let title_font = egui::FontId::proportional(13.0);
    let title_galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap("Pinned".to_owned(), title_font, p.weak));
    ui.painter().galley(
        egui::pos2(
            header_rect.left() + 28.0,
            header_rect.center().y - title_galley.size().y / 2.0,
        ),
        title_galley,
        p.weak,
    );
    header_resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &header_label)
    });
    if header_resp.clicked() {
        is_open = !is_open;
        ui.ctx().data_mut(|data| data.insert_temp(open_id, is_open));
    }

    if is_open {
        ui.add_space(ROW_GAP);
        egui::ScrollArea::vertical()
            .id_salt("pinned_requests_scroll")
            .max_height(180.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = ROW_GAP;
                let count = pins.len();
                for (index, pin) in pins.iter().enumerate() {
                    let is_active = active == Some((pin.path.as_path(), pin.block_index));
                    let tooltip = match (&pin.method, &pin.url) {
                        (Some(method), Some(url)) => {
                            format!("{} · {method} {url}", pin.path.display())
                        }
                        _ => format!("{} · {}", pin.path.display(), pin.name),
                    };

                    let bg_idx = ui.painter().add(egui::Shape::Noop);
                    let hover_id = ui.make_persistent_id(("pin_row_hover", index));
                    let show_unpin = ui
                        .ctx()
                        .data(|d| d.get_temp::<bool>(hover_id).unwrap_or(false));
                    let mut jumped = false;
                    let mut unpin_hovered = false;
                    let mut unpin_focused = false;

                    let row_scope = ui.scope_builder(
                        egui::UiBuilder::new()
                            .id_salt(("pin_row", index))
                            .sense(egui::Sense::click()),
                        |ui| {
                            egui::Frame::new()
                                .inner_margin(egui::Margin {
                                    left: 8,
                                    // Same gap as above and below the unpin button.
                                    right: 3,
                                    top: 2,
                                    bottom: 2,
                                })
                                .show(ui, |ui| {
                                    let inner_w = (ui.available_width()).max(1.0);
                                    ui.set_min_width(inner_w);
                                    // The row's right edge, however short the name is cut.
                                    let inner_right = ui.max_rect().right();
                                    let row_inner = ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 0.0;
                                        let badge =
                                            theme::method_text(ui, pin.method.as_deref(), 52.0, &p)
                                                .on_hover_text(&tooltip);
                                        if badge.clicked() {
                                            jumped = true;
                                        }
                                        attach_context_menu(&badge, index, count, &mut action);

                                        let reserve_unpin = if show_unpin { 24.0 } else { 5.0 };
                                        let label_w =
                                            (ui.available_width() - reserve_unpin).max(20.0);
                                        let name_text =
                                            egui::RichText::new(&pin.name).color(p.text);
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(label_w, ROW_HEIGHT - 4.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.set_width(label_w);
                                                ui.add(
                                                    egui::Label::new(name_text)
                                                        .selectable(false)
                                                        .truncate(),
                                                )
                                                .on_hover_text(&tooltip);
                                            },
                                        );
                                    });

                                    let btn_size = egui::Vec2::splat(20.0);
                                    let btn_rect = egui::Rect::from_min_size(
                                        egui::pos2(
                                            inner_right - btn_size.x,
                                            row_inner.response.rect.center().y - btn_size.y / 2.0,
                                        ),
                                        btn_size,
                                    );
                                    let unpin_resp = ui
                                        .scope_builder(
                                            egui::UiBuilder::new()
                                                .id_salt(("pin_unpin", index))
                                                .max_rect(btn_rect),
                                            |ui| {
                                                theme::hover_danger_icon_button(
                                                    ui,
                                                    icons::X,
                                                    "×",
                                                    btn_size,
                                                    show_unpin,
                                                    &p,
                                                )
                                                .on_hover_text("Unpin request")
                                            },
                                        )
                                        .inner;
                                    unpin_hovered = unpin_resp.hovered();
                                    unpin_focused = unpin_resp.has_focus();
                                    if unpin_resp.clicked() {
                                        action = Some(PinSidebarAction::Unpin(index));
                                    }
                                });
                        },
                    );

                    let row_resp = row_scope.response.on_hover_text(&tooltip);
                    let now_hovered = row_resp.hovered() || unpin_hovered || unpin_focused;
                    if now_hovered != show_unpin {
                        ui.ctx().data_mut(|d| d.insert_temp(hover_id, now_hovered));
                        ui.ctx().request_repaint();
                    }
                    row_resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &pin.name)
                    });
                    if row_resp.clicked() {
                        jumped = true;
                    }
                    attach_context_menu(&row_resp, index, count, &mut action);
                    if jumped && action.is_none() {
                        action = Some(PinSidebarAction::Jump(index));
                    }

                    let row_rect = row_resp.rect;
                    theme::paint_sidebar_row_bg_at(
                        ui.painter(),
                        bg_idx,
                        row_rect,
                        is_active,
                        now_hovered,
                        &p,
                    );
                    theme::paint_focus_ring(
                        ui.painter(),
                        row_rect,
                        egui::CornerRadius::same(6),
                        &row_resp,
                        &p,
                    );
                }
            });
    }

    ui.add_space(12.0);
    theme::hairline(ui, &p);
    ui.add_space(12.0);
    action
}

fn attach_context_menu(
    response: &egui::Response,
    index: usize,
    count: usize,
    action: &mut Option<PinSidebarAction>,
) {
    response.context_menu(|ui| {
        if ui.button("Open").clicked() {
            *action = Some(PinSidebarAction::Jump(index));
            ui.close();
        }
        if ui
            .add_enabled(index > 0, egui::Button::new("Move up"))
            .clicked()
        {
            *action = Some(PinSidebarAction::MoveUp(index));
            ui.close();
        }
        if ui
            .add_enabled(index + 1 < count, egui::Button::new("Move down"))
            .clicked()
        {
            *action = Some(PinSidebarAction::MoveDown(index));
            ui.close();
        }
        ui.separator();
        if ui.button("Unpin").clicked() {
            *action = Some(PinSidebarAction::Unpin(index));
            ui.close();
        }
    });
}
