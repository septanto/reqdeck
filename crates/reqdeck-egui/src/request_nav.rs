//! Previous/next stepper, position, and picker for the requests of one `.http` file, shared by
//! the Raw and Cards toolbars.

use crate::theme::{self, Palette, Tip as _};
use eframe::egui;
use reqdeck_core::parser::RequestBlock;

/// Smallest width `theme::picker_button` takes: padding, chevron, and a sliver of the name.
const MIN_PICKER_WIDTH: f32 = 64.0;

pub struct RequestNav<'a> {
    /// Id of the picker popup, unique per toolbar.
    pub picker_id: &'static str,
    pub blocks: &'a [RequestBlock],
    /// Request named by the picker button and counted by the position label.
    pub current: usize,
    /// Request with a checkmark in the picker.
    pub checked: Option<usize>,
    pub prev: Option<usize>,
    pub next: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestNavAction {
    /// Moved to a neighbour with the previous/next buttons.
    Step(usize),
    /// Chose a request by name in the picker.
    Pick(usize),
}

pub fn show_request_nav(
    ui: &mut egui::Ui,
    nav: &RequestNav<'_>,
    p: &Palette,
) -> Option<RequestNavAction> {
    let mut action = None;
    ui.spacing_mut().item_spacing.x = 6.0;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (icon, label, key, target) in [
            (crate::icons::ARROW_UP, "Previous request", "↑", nav.prev),
            (crate::icons::ARROW_DOWN, "Next request", "↓", nav.next),
        ] {
            let clicked = theme::toolbar_icon_button(ui, icon, label, false, target.is_some(), p)
                .tip(label, Some(&theme::alt_shortcut_label(key)))
                .clicked();
            if clicked && let Some(index) = target {
                action = Some(RequestNavAction::Step(index));
            }
        }
    });

    ui.add(
        egui::Label::new(
            egui::RichText::new(format!("{}/{}", nav.current + 1, nav.blocks.len()))
                .small()
                .color(p.tint(p.weak, 175)),
        )
        .selectable(false),
    );

    // A narrow pane keeps the arrows and drops the picker, rather than running into the
    // buttons on the right.
    if ui.available_width() < MIN_PICKER_WIDTH {
        return action;
    }
    let name = nav
        .blocks
        .get(nav.current)
        .map_or("", |block| block.name.as_str());
    let picker_id = egui::Id::unique(nav.picker_id);
    let picker_open = egui::Popup::is_id_open(ui.ctx(), picker_id);
    let picker = theme::picker_button(ui, name, "Jump to request", picker_open, true, p)
        .tip("Jump to a request in this file", None);
    egui::Popup::menu(&picker)
        .id(picker_id)
        .align(egui::RectAlign::BOTTOM_START)
        .gap(6.0)
        .width(320.0)
        .frame(theme::dropdown_frame(p))
        .show(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (index, block) in nav.blocks.iter().enumerate() {
                        let (method, _) = block.method_and_url();
                        if theme::dropdown_request_item(
                            ui,
                            method,
                            &block.name,
                            block.request_id.as_deref(),
                            nav.checked == Some(index),
                            p,
                        )
                        .clicked()
                        {
                            action = Some(RequestNavAction::Pick(index));
                            ui.close();
                        }
                    }
                });
        });
    action
}
