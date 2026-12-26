//! Hover documentation tooltips for ReqDeck's JavaScript scripting API in Raw mode.
//!
//! Delegates token-to-doc resolution to `reqdeck_core::script::hover`.

use crate::editor_snippets::{DocTooltipCard, show_doc_tooltip};
use eframe::egui;
use reqdeck_core::{
    highlight::Span,
    script::hover::{JsHoverDoc, resolve_hover_doc},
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
    match doc {
        JsHoverDoc::Api(api) => show_doc_tooltip(
            response,
            DocTooltipCard {
                title: api.signature,
                return_type: api.return_type,
                summary: api.summary,
                footer: api.note,
                footer_monospace: false,
            },
        ),
        JsHoverDoc::Directive(dir) => {
            let range = format!("Allowed range: {}", dir.range);
            show_doc_tooltip(
                response,
                DocTooltipCard {
                    title: dir.signature,
                    return_type: None,
                    summary: dir.summary,
                    footer: Some(&range),
                    footer_monospace: false,
                },
            );
        }
    }
    true
}
