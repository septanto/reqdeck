//! Hover documentation tooltips for `.http` syntax elements in Raw mode.
//!
//! Complements [`crate::variable_tooltip`] (which handles `{{variable}}`, `{{$env.NAME}}`,
//! and response references): delegates token-to-doc resolution to
//! `reqdeck_core::http_lang::hover`.

use crate::theme::Palette;
use eframe::egui;
use reqdeck_core::{
    highlight::Span,
    http_lang::{
        catalog::{HttpHeaderDoc, HttpSyntaxDoc},
        hover::{HttpHoverDoc, resolve_hover_doc},
    },
};

/// Show a `.http` syntax/method/header tooltip for a precomputed hovered byte offset.
///
/// Returns `true` when a tooltip was displayed.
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
            HttpHoverDoc::Syntax(syntax) => render_syntax_tooltip(ui, syntax),
            HttpHoverDoc::Header(header) => render_header_tooltip(ui, header),
        }
    });
    true
}

fn render_syntax_tooltip(ui: &mut egui::Ui, doc: &HttpSyntaxDoc) {
    let p = Palette::of(ui.ctx());
    ui.label(
        egui::RichText::new(doc.signature)
            .monospace()
            .strong()
            .color(p.accent),
    );
    ui.add_space(3.0);
    ui.label(egui::RichText::new(doc.summary).small().color(p.text));
    if let Some(note) = doc.note {
        ui.add_space(2.0);
        ui.label(egui::RichText::new(note).small().color(p.weak));
    }
}

fn render_header_tooltip(ui: &mut egui::Ui, doc: &HttpHeaderDoc) {
    let p = Palette::of(ui.ctx());
    ui.label(
        egui::RichText::new(doc.name)
            .monospace()
            .strong()
            .color(p.accent),
    );
    ui.add_space(3.0);
    ui.label(egui::RichText::new(doc.summary).small().color(p.text));
    ui.add_space(2.0);
    ui.label(
        egui::RichText::new(doc.example)
            .monospace()
            .small()
            .color(p.weak),
    );
}
