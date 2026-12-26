//! Hover documentation tooltips for ReqDeck's JavaScript scripting API in Raw mode.
//!
//! Delegates token-to-doc resolution to `reqdeck_core::script::hover`.

use crate::theme::Palette;
use eframe::egui;
use reqdeck_core::{
    highlight::Span,
    script::{
        catalog::{ApiDoc, DirectiveDoc},
        hover::{JsHoverDoc, resolve_hover_doc},
    },
};

/// Show a ReqDeck JS API or directive tooltip for a precomputed hovered byte offset
/// (used by the retained `code_editor` widget).
pub fn show_for_byte(
    response: &egui::Response,
    text: &str,
    spans: &[Span],
    byte_offset: Option<usize>,
) -> bool {
    if !response.hovered() {
        return false;
    }
    let Some(byte_offset) = byte_offset else {
        return false;
    };
    let Some(doc) = resolve_hover_doc(text, spans, byte_offset) else {
        return false;
    };
    let _ = response.clone().on_hover_ui_at_pointer(|ui| {
        ui.set_max_width(360.0);
        match doc {
            JsHoverDoc::Api(api) => render_api_tooltip(ui, api),
            JsHoverDoc::Directive(dir) => render_directive_tooltip(ui, dir),
        }
    });
    true
}

fn render_api_tooltip(ui: &mut egui::Ui, doc: &ApiDoc) {
    let p = Palette::of(ui.ctx());
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            egui::RichText::new(doc.signature)
                .monospace()
                .strong()
                .color(p.accent),
        );
        if let Some(ret) = doc.return_type {
            ui.label(
                egui::RichText::new(format!("-> {ret}"))
                    .monospace()
                    .small()
                    .color(p.weak),
            );
        }
    });
    ui.add_space(3.0);
    ui.label(egui::RichText::new(doc.summary).small().color(p.text));
    if let Some(note) = doc.note {
        ui.add_space(2.0);
        ui.label(egui::RichText::new(note).small().color(p.weak));
    }
}

fn render_directive_tooltip(ui: &mut egui::Ui, doc: &DirectiveDoc) {
    let p = Palette::of(ui.ctx());
    ui.label(
        egui::RichText::new(doc.signature)
            .monospace()
            .strong()
            .color(p.accent),
    );
    ui.add_space(3.0);
    ui.label(egui::RichText::new(doc.summary).small().color(p.text));
    ui.add_space(2.0);
    ui.label(
        egui::RichText::new(format!("Allowed range: {}", doc.range))
            .small()
            .color(p.weak),
    );
}
