use crate::{
    icons,
    theme::{self, Palette},
};
use eframe::egui;
use posterman_core::state::PinnedRequest;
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

    let open_id = egui::Id::new("pinned_requests_open");
    let mut is_open = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(open_id).unwrap_or(true));

    let header_label = format!("PINNED ({})", pins.len());
    let header_width = ui.available_width().max(1.0);
    let (header_rect, header_resp) =
        ui.allocate_exact_size(egui::vec2(header_width, 22.0), egui::Sense::click());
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
    let chevron_font = icons::font(ui.ctx(), 11.5);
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

    let title_font = egui::FontId::proportional(11.0);
    let title_galley = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(header_label.clone(), title_font, p.weak));
    ui.painter().galley(
        egui::pos2(
            header_rect.left() + 20.0,
            header_rect.center().y - title_galley.size().y / 2.0,
        ),
        title_galley,
        p.weak,
    );
    header_resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &header_label)
    });
    if header_resp.clicked() {
        is_open = !is_open;
        ui.ctx().data_mut(|data| data.insert_temp(open_id, is_open));
    }

    if is_open {
        ui.add_space(3.0);
        egui::ScrollArea::vertical()
            .id_salt("pinned_requests_scroll")
            .max_height(180.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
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
                    let mut jumped = false;

                    let row_scope = ui.scope_builder(
                        egui::UiBuilder::new()
                            .id_salt(("pin_row", index))
                            .sense(egui::Sense::click()),
                        |ui| {
                            egui::Frame::new()
                                .inner_margin(egui::Margin {
                                    left: 7,
                                    right: 5,
                                    top: 3,
                                    bottom: 3,
                                })
                                .show(ui, |ui| {
                                    ui.set_min_width((ui.available_width() - 12.0).max(1.0));
                                    ui.horizontal(|ui| {
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let unpin_resp = ui
                                                    .add(
                                                        egui::Button::new(
                                                            egui::RichText::new("×")
                                                                .small()
                                                                .color(p.weak),
                                                        )
                                                        .frame(false),
                                                    )
                                                    .on_hover_text("Unpin request");
                                                if unpin_resp.clicked() {
                                                    action = Some(PinSidebarAction::Unpin(index));
                                                }

                                                ui.with_layout(
                                                    egui::Layout::left_to_right(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        let badge = theme::compact_method_pill(
                                                            ui,
                                                            pin.method.as_deref(),
                                                            &p,
                                                        )
                                                        .on_hover_text(&tooltip);
                                                        if badge.clicked() {
                                                            jumped = true;
                                                        }
                                                        attach_context_menu(
                                                            &badge,
                                                            index,
                                                            count,
                                                            &mut action,
                                                        );

                                                        let name_text = if is_active {
                                                            egui::RichText::new(&pin.name)
                                                                .strong()
                                                                .color(p.text)
                                                        } else {
                                                            egui::RichText::new(&pin.name)
                                                                .color(p.text)
                                                        };
                                                        ui.add(
                                                            egui::Label::new(name_text)
                                                                .selectable(false)
                                                                .truncate(),
                                                        )
                                                        .on_hover_text(&tooltip);
                                                    },
                                                );
                                            },
                                        );
                                    });
                                });
                        },
                    );

                    let row_resp = row_scope.response.on_hover_text(&tooltip);
                    if row_resp.clicked() {
                        jumped = true;
                    }
                    attach_context_menu(&row_resp, index, count, &mut action);
                    if jumped && action.is_none() {
                        action = Some(PinSidebarAction::Jump(index));
                    }

                    let row_rect = row_resp.rect;
                    let row_hovered = row_resp.hovered();
                    let bg = if is_active {
                        p.tint(p.accent, if p.dark { 34 } else { 22 })
                    } else if row_hovered {
                        p.tint(p.text, if p.dark { 14 } else { 10 })
                    } else {
                        egui::Color32::TRANSPARENT
                    };
                    if bg != egui::Color32::TRANSPARENT {
                        ui.painter().set(
                            bg_idx,
                            egui::Shape::rect_filled(row_rect, egui::CornerRadius::same(6), bg),
                        );
                    }
                    theme::paint_focus_ring(
                        ui.painter(),
                        row_rect,
                        egui::CornerRadius::same(6),
                        &row_resp,
                        &p,
                    );
                    if is_active {
                        let bar = egui::Rect::from_min_max(
                            egui::pos2(row_rect.left() + 1.0, row_rect.top() + 4.0),
                            egui::pos2(row_rect.left() + 3.5, row_rect.bottom() - 4.0),
                        );
                        ui.painter()
                            .rect_filled(bar, egui::CornerRadius::same(2), p.accent);
                    }
                }
            });
    }

    ui.add_space(6.0);
    theme::hairline(ui, &p);
    ui.add_space(6.0);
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
