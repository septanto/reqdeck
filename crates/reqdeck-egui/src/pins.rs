use crate::{
    explorer::{ROW_GAP, ROW_HEIGHT},
    icons,
    theme::{self, Palette},
};
use eframe::egui::{self, CornerRadius, FontId, Sense, Vec2};
use reqdeck_core::state::PinnedRequest;
use std::path::Path;

const METHOD_SLOT_WIDTH: f32 = 52.0;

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

    let header_width = ui.available_width().max(1.0);
    let (header_rect, header_resp) =
        ui.allocate_exact_size(Vec2::new(header_width, ROW_HEIGHT), Sense::click());
    if header_resp.hovered() {
        ui.painter().rect_filled(
            header_rect,
            CornerRadius::same(5),
            p.tint(p.text, if p.dark { 14 } else { 10 }),
        );
    }
    theme::paint_focus_ring(
        ui.painter(),
        header_rect,
        CornerRadius::same(5),
        &header_resp,
        &p,
    );

    let chevron = if is_open {
        icons::CHEVRON_DOWN
    } else {
        icons::CHEVRON_RIGHT
    };
    let chevron_font = icons::font(ui.ctx(), 16.0);
    theme::paint_centered_glyph(
        ui,
        ui.painter(),
        chevron,
        &chevron_font,
        p.weak,
        egui::pos2(header_rect.left() + 12.0, header_rect.center().y),
    );

    let title_galley = theme::galley(ui, "Pinned", &FontId::proportional(13.0), p.weak);
    ui.painter().galley(
        egui::pos2(
            header_rect.left() + 28.0,
            header_rect.center().y - title_galley.size().y / 2.0,
        ),
        title_galley,
        p.weak,
    );
    let pin_count = pins.len();
    header_resp.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            ui.is_enabled(),
            format!("Pinned ({pin_count})"),
        )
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
                    if let Some(row_action) = show_pin_row(ui, pin, index, count, is_active, &p) {
                        action = Some(row_action);
                    }
                }
            });
    }

    ui.add_space(12.0);
    theme::hairline(ui, &p);
    ui.add_space(12.0);
    action
}

fn show_pin_row(
    ui: &mut egui::Ui,
    pin: &PinnedRequest,
    index: usize,
    count: usize,
    is_active: bool,
    p: &Palette,
) -> Option<PinSidebarAction> {
    let mut action = None;
    let width = ui.available_width().max(1.0);
    let (rect, row_resp) = ui.allocate_exact_size(Vec2::new(width, ROW_HEIGHT), Sense::click());

    let unpin_size = Vec2::splat(20.0);
    let unpin_rect = egui::Rect::from_center_size(
        egui::pos2(rect.right() - 3.0 - unpin_size.x / 2.0, rect.center().y),
        unpin_size,
    );
    let unpin_id = ui.make_persistent_id(("pin_unpin", index));
    let unpin_resp = ui.interact(unpin_rect, unpin_id, Sense::click());
    unpin_resp.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            ui.is_enabled(),
            format!("Unpin {}", pin.name),
        )
    });

    let unpin_hovered = unpin_resp.hovered();
    let row_hovered = row_resp.hovered() || unpin_hovered || unpin_resp.has_focus();

    let painter = ui.painter();
    theme::paint_sidebar_row_bg(painter, rect, is_active, row_hovered, p);
    theme::paint_focus_ring(painter, rect, CornerRadius::same(6), &row_resp, p);

    let cy = rect.center().y;
    let mut x = rect.left() + 8.0;

    // Method label in a fixed-width slot.
    let (method_label, method_color) = match pin.method.as_deref() {
        Some(method) => (method, theme::method_color(method, p)),
        None => ("ERR", p.danger),
    };
    let method_galley = theme::galley(ui, method_label, &FontId::proportional(11.0), method_color);
    let method_slot = (method_galley.size().x + 8.0).max(METHOD_SLOT_WIDTH);
    painter.galley(
        egui::pos2(x, cy - method_galley.size().y / 2.0),
        method_galley,
        method_color,
    );
    x += method_slot;

    // Truncated request name (constant right reserve so text never jumps on hover).
    let right_reserve = unpin_size.x + 7.0;
    let max_text_w = (rect.right() - right_reserve - x).max(20.0);
    let name_galley = theme::galley_truncated(
        ui,
        &pin.name,
        max_text_w,
        &FontId::proportional(13.0),
        p.text,
    );
    painter.galley(
        egui::pos2(x, cy - name_galley.size().y / 2.0),
        name_galley,
        p.text,
    );

    // Reveal the unpin `×` button on hover or keyboard focus without shifting layout.
    if row_hovered {
        let radius = CornerRadius::same(5);
        if unpin_hovered {
            painter.rect_filled(unpin_rect, radius, p.active_tint(p.danger));
        }
        theme::paint_focus_ring(painter, unpin_rect, radius, &unpin_resp, p);
        let icon_color = if unpin_hovered { p.danger } else { p.weak };
        let icon_font = icons::font(ui.ctx(), 12.0);
        theme::paint_centered_glyph(
            ui,
            painter,
            icons::X,
            &icon_font,
            icon_color,
            unpin_rect.center(),
        );
    }

    row_resp
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &pin.name));

    let unpin_resp = unpin_resp.on_hover_text("Unpin request");
    let row_resp = row_resp.on_hover_ui(|ui| {
        let tooltip = match (&pin.method, &pin.url) {
            (Some(method), Some(url)) => format!("{} · {method} {url}", pin.path.display()),
            _ => format!("{} · {}", pin.path.display(), pin.name),
        };
        ui.label(tooltip);
    });

    if unpin_resp.clicked() {
        action = Some(PinSidebarAction::Unpin(index));
    } else if row_resp.clicked() {
        action = Some(PinSidebarAction::Jump(index));
    }
    attach_context_menu(&row_resp, index, count, &mut action);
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
