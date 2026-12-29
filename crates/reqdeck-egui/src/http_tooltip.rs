//! Hover documentation tooltips for `.http` syntax elements in Raw mode.
//!
//! Complements [`crate::variable_tooltip`] (which handles `{{variable}}`, `{{$env.NAME}}`,
//! and response references): delegates token-to-doc resolution to
//! `reqdeck_core::http_lang::hover`.

use crate::editor_snippets::{DocTooltipCard, show_doc_tooltip};
use eframe::egui;
use reqdeck_core::{
    highlight::Span,
    http_lang::{
        catalog::HttpRefSection,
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
    let card = match doc {
        HttpHoverDoc::Syntax(syntax) => DocTooltipCard {
            title: if syntax.section == HttpRefSection::Methods {
                syntax.name
            } else {
                syntax.signature
            },
            return_type: None,
            summary: syntax.summary,
            footer: syntax.note,
            footer_monospace: false,
        },
        HttpHoverDoc::Header(header) => DocTooltipCard {
            title: header.name,
            return_type: None,
            summary: header.summary,
            footer: Some(header.example),
            footer_monospace: true,
        },
    };
    show_doc_tooltip(response, card);
    true
}
