//! Hover documentation tooltips for `.http` syntax and ReqDeck's JavaScript scripting API
//! in Raw mode.
//!
//! Complements [`crate::variable_tooltip`] (which handles `{{variable}}`, `{{$env.NAME}}`,
//! and response references): delegates token-to-doc resolution to
//! `reqdeck_core::http_lang::hover` and `reqdeck_core::script::hover`.

use crate::editor_snippets::{DocTooltipCard, show_doc_tooltip};
use eframe::egui;
use reqdeck_core::{
    highlight::Span,
    http_lang::{
        catalog::HttpRefSection,
        hover::{self as http_hover, HttpHoverDoc},
    },
    script::hover::{self as js_hover, JsHoverDoc},
};

/// Show a `.http` syntax/method/header tooltip for a precomputed hovered byte offset.
///
/// Returns `true` when a tooltip was displayed.
pub fn show_http_for_byte(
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
    let Some(doc) = http_hover::resolve_hover_doc(text, spans, byte_offset) else {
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

/// Show a ReqDeck JS API or directive tooltip for a precomputed hovered byte offset.
///
/// Returns `true` when a tooltip was displayed.
pub fn show_js_for_byte(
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
    let Some(doc) = js_hover::resolve_hover_doc(text, spans, byte_offset) else {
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
