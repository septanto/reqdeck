//! Hover documentation tooltips for `.http` syntax elements in Raw mode.
//!
//! Complements [`crate::variable_tooltip`] (which handles `{{variable}}`, `{{$env.NAME}}`,
//! and response references): reuses the retained code editor's token spans and precomputed
//! hovered byte offset so hovering HTTP methods, standard headers, `# @name`, `@var =`,
//! `< path` / `<@ path` file includes, `###` separators, multipart boundaries, query
//! continuations, or HTTP versions incurs zero per-frame re-lexing or disk I/O.

use crate::theme::Palette;
use eframe::egui;
use reqdeck_core::{
    highlight::{Span, TokenKind},
    http_lang::catalog::{self, HttpHeaderDoc, HttpSyntaxDoc},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HttpHoverDoc {
    Syntax(&'static HttpSyntaxDoc),
    Header(&'static HttpHeaderDoc),
}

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

/// Resolve the `.http` syntax or header documentation covering `byte_offset` in `text`.
fn resolve_hover_doc(text: &str, spans: &[Span], byte_offset: usize) -> Option<HttpHoverDoc> {
    let span_idx = span_index_at_byte(spans, byte_offset)?;
    let span = &spans[span_idx];
    let raw = text.get(span.range.clone())?;

    match span.kind {
        TokenKind::Variable | TokenKind::MissingVariable => None,
        TokenKind::Method => {
            let trimmed = raw.trim();
            if trimmed == "<" || trimmed == "<@" {
                return catalog::lookup_syntax(trimmed).map(HttpHoverDoc::Syntax);
            }
            catalog::lookup_method(trimmed).map(HttpHoverDoc::Syntax)
        }
        TokenKind::Header => {
            let trimmed = raw.trim();
            if trimmed == "@name" {
                return catalog::lookup_syntax("@name").map(HttpHoverDoc::Syntax);
            }
            if trimmed.starts_with('@') && trimmed.ends_with('=') {
                return catalog::lookup_syntax("@var").map(HttpHoverDoc::Syntax);
            }
            let header_name = trimmed.trim_end_matches(':').trim();
            catalog::lookup_header(header_name).map(HttpHoverDoc::Header)
        }
        TokenKind::Separator => {
            let trimmed = raw.trim();
            if trimmed.starts_with("###") {
                return catalog::lookup_syntax("###").map(HttpHoverDoc::Syntax);
            }
            if trimmed.starts_with("--") {
                return catalog::lookup_syntax("boundary").map(HttpHoverDoc::Syntax);
            }
            None
        }
        TokenKind::Url => {
            let line_start = text[..byte_offset].rfind('\n').map_or(0, |i| i + 1);
            let line_end = text[byte_offset..]
                .find('\n')
                .map_or(text.len(), |i| byte_offset + i);
            let line = &text[line_start..line_end];
            let trimmed_line = line.trim_start();
            if trimmed_line.starts_with(['?', '&']) {
                let prefix_byte = line_start + (line.len() - trimmed_line.len());
                if byte_offset == prefix_byte {
                    return catalog::lookup_syntax("query").map(HttpHoverDoc::Syntax);
                }
            }
            // Hovering an HTTP version token (`HTTP/1.0`, `HTTP/1.1`, `HTTP/2`, `HTTP/2.0`)
            if let Some(tok) = word_at_byte(text, byte_offset)
                && matches!(tok, "HTTP/1.0" | "HTTP/1.1" | "HTTP/2" | "HTTP/2.0")
            {
                return catalog::lookup_syntax("http_version").map(HttpHoverDoc::Syntax);
            }
            None
        }
        TokenKind::Plain => {
            if let Some(tok) = word_at_byte(text, byte_offset)
                && matches!(tok, "HTTP/1.0" | "HTTP/1.1" | "HTTP/2" | "HTTP/2.0")
            {
                return catalog::lookup_syntax("http_version").map(HttpHoverDoc::Syntax);
            }
            None
        }
        TokenKind::Comment | TokenKind::String | TokenKind::Number => None,
    }
}

fn span_index_at_byte(spans: &[Span], byte_offset: usize) -> Option<usize> {
    spans
        .binary_search_by(|span| {
            if byte_offset < span.range.start {
                std::cmp::Ordering::Greater
            } else if byte_offset >= span.range.end {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .ok()
}

fn word_at_byte(text: &str, byte_offset: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    if byte_offset >= bytes.len() || bytes[byte_offset].is_ascii_whitespace() {
        return None;
    }
    let mut start = byte_offset;
    while start > 0 && !bytes[start - 1].is_ascii_whitespace() {
        start -= 1;
    }
    let mut end = byte_offset + 1;
    while end < bytes.len() && !bytes[end].is_ascii_whitespace() {
        end += 1;
    }
    text.get(start..end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_methods_headers_directives_separators_files_and_versions() {
        let src = r#"@baseUrl = https://api.test
### Create user
# @name createUser
POST {{baseUrl}}/users HTTP/1.1
  ?dryRun=true
Authorization: Bearer {{token}}
Content-Type: application/json

<@ ./payload.json
"#;
        let spans = reqdeck_core::highlight::http_spans_with_responses(src, None, None);
        let at = |needle: &str| src.find(needle).unwrap();

        assert!(matches!(
            resolve_hover_doc(src, &spans, at("@baseUrl")),
            Some(HttpHoverDoc::Syntax(s)) if s.name == "@var"
        ));
        assert!(matches!(
            resolve_hover_doc(src, &spans, at("###")),
            Some(HttpHoverDoc::Syntax(s)) if s.name == "###"
        ));
        assert!(matches!(
            resolve_hover_doc(src, &spans, at("@name")),
            Some(HttpHoverDoc::Syntax(s)) if s.name == "@name"
        ));
        assert!(matches!(
            resolve_hover_doc(src, &spans, at("POST")),
            Some(HttpHoverDoc::Syntax(s)) if s.name == "POST"
        ));
        assert!(matches!(
            resolve_hover_doc(src, &spans, at("HTTP/1.1")),
            Some(HttpHoverDoc::Syntax(s)) if s.name == "http_version"
        ));
        assert!(matches!(
            resolve_hover_doc(src, &spans, at("?dryRun")),
            Some(HttpHoverDoc::Syntax(s)) if s.name == "query"
        ));
        assert!(matches!(
            resolve_hover_doc(src, &spans, at("Authorization")),
            Some(HttpHoverDoc::Header(h)) if h.name == "Authorization"
        ));
        assert!(matches!(
            resolve_hover_doc(src, &spans, at("<@")),
            Some(HttpHoverDoc::Syntax(s)) if s.name == "<@"
        ));
        // Variables stay delegated to variable_tooltip.
        assert!(resolve_hover_doc(src, &spans, at("{{baseUrl}}") + 2).is_none());
    }

    #[test]
    fn resolves_binary_include_and_multipart_boundary_and_ignores_unknown_headers() {
        let src = "POST https://api.test/up\nContent-Type: multipart/form-data; boundary=b\nX-Unknown-Custom: 1\n\n--b\nContent-Disposition: form-data; name=\"f\"\n\n< ./a.bin\n--b--\n";
        let spans = reqdeck_core::highlight::http_spans_with_responses(src, None, None);
        assert!(matches!(
            resolve_hover_doc(src, &spans, src.find("--b").unwrap()),
            Some(HttpHoverDoc::Syntax(s)) if s.name == "boundary"
        ));
        assert!(matches!(
            resolve_hover_doc(src, &spans, src.find("< ./a.bin").unwrap()),
            Some(HttpHoverDoc::Syntax(s)) if s.name == "<"
        ));
        assert!(resolve_hover_doc(src, &spans, src.find("X-Unknown-Custom").unwrap()).is_none());
    }
}
