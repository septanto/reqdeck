use crate::theme::{self, Palette};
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

    let header_text = egui::RichText::new(format!("PINNED ({})", pins.len()))
        .small()
        .strong()
        .color(p.weak);

    egui::CollapsingHeader::new(header_text)
        .id_salt("pinned_requests")
        .default_open(true)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("pinned_requests_scroll")
                .max_height(180.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let count = pins.len();
                    for (index, pin) in pins.iter().enumerate() {
                        let is_active = active == Some((pin.path.as_path(), pin.block_index));
                        let tooltip = match (&pin.method, &pin.url) {
                            (Some(method), Some(url)) => {
                                format!("{} · {method} {url}", pin.path.display())
                            }
                            _ => format!("{} · {}", pin.path.display(), pin.name),
                        };

                        let fill = if is_active {
                            p.tint(p.accent, if p.dark { 40 } else { 26 })
                        } else {
                            egui::Color32::TRANSPARENT
                        };
                        let stroke = if is_active {
                            egui::Stroke::new(1.0, p.tint(p.accent, 110))
                        } else {
                            egui::Stroke::NONE
                        };

                        egui::Frame::new()
                            .fill(fill)
                            .stroke(stroke)
                            .corner_radius(6)
                            .inner_margin(egui::Margin::symmetric(5, 3))
                            .show(ui, |ui| {
                                ui.push_id(("pin_row", index), |ui| {
                                    let mut jumped = false;
                                    ui.horizontal(|ui| {
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            egui::RichText::new("×")
                                                                .small()
                                                                .color(p.weak),
                                                        )
                                                        .frame(false),
                                                    )
                                                    .on_hover_text("Unpin request")
                                                    .clicked()
                                                {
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
                                                        let label = ui
                                                            .add(
                                                                egui::Label::new(name_text)
                                                                    .truncate()
                                                                    .sense(egui::Sense::click()),
                                                            )
                                                            .on_hover_text(&tooltip);
                                                        if label.clicked() {
                                                            jumped = true;
                                                        }
                                                        attach_context_menu(
                                                            &label,
                                                            index,
                                                            count,
                                                            &mut action,
                                                        );

                                                        let remaining =
                                                            ui.available_width().max(0.0);
                                                        if remaining > 0.0 {
                                                            let filler = ui
                                                                .allocate_response(
                                                                    egui::vec2(
                                                                        remaining,
                                                                        ui.spacing()
                                                                            .interact_size
                                                                            .y,
                                                                    ),
                                                                    egui::Sense::click(),
                                                                )
                                                                .on_hover_text(&tooltip);
                                                            if filler.clicked() {
                                                                jumped = true;
                                                            }
                                                            attach_context_menu(
                                                                &filler,
                                                                index,
                                                                count,
                                                                &mut action,
                                                            );
                                                        }
                                                    },
                                                );
                                            },
                                        );
                                    });
                                    if jumped && action.is_none() {
                                        action = Some(PinSidebarAction::Jump(index));
                                    }
                                });
                            });
                    }
                });
        });

    ui.add_space(4.0);
    ui.separator();
    ui.add_space(2.0);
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
        if ui.button("Unpin").clicked() {
            *action = Some(PinSidebarAction::Unpin(index));
            ui.close();
        }
    });
}
