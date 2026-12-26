//! Shared snippet insertion planning (re-exported from `reqdeck-core`) and
//! reference-row rendering used by both `js_snippets` and `http_snippets`.

use crate::theme::Palette;
use eframe::egui;
pub use reqdeck_core::code_editor::snippet::{SnippetInsertion, plan_snippet_insertion};

/// Render a clickable entry row inside a searchable quick-reference popover (`API` or `Syntax`).
pub fn reference_row(
    ui: &mut egui::Ui,
    signature: &str,
    summary: &str,
    detail: Option<&str>,
    p: &Palette,
) -> egui::Response {
    let response = ui
        .allocate_ui_with_layout(
            egui::vec2(ui.available_width(), 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                let frame = egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(8, 5))
                    .corner_radius(6);
                let prepared = frame.show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(signature)
                                    .monospace()
                                    .small()
                                    .strong()
                                    .color(p.accent),
                            )
                            .selectable(false),
                        );
                        if let Some(detail) = detail {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(detail)
                                        .monospace()
                                        .small()
                                        .color(p.weak),
                                )
                                .selectable(false),
                            );
                        }
                    });
                    ui.add(
                        egui::Label::new(egui::RichText::new(summary).small().color(p.text))
                            .selectable(false),
                    );
                });
                let click = ui.interact(
                    prepared.response.rect,
                    ui.make_persistent_id(signature),
                    egui::Sense::click(),
                );
                if click.hovered() {
                    ui.painter().rect_filled(
                        prepared.response.rect,
                        6.0,
                        p.tint(p.accent, if p.dark { 22 } else { 16 }),
                    );
                }
                let accessible = format!("Insert {signature}");
                click.widget_info(move || {
                    egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &accessible)
                });
                click
            },
        )
        .inner;
    response.on_hover_text("Click to insert at cursor")
}
