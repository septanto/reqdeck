//! Hover documentation tooltips for Posterman's JavaScript scripting API in Raw mode.
//!
//! Reuses [`HighlightCache`]'s retained token spans and [`crate::variable_tooltip::byte_offset_at_pointer`]
//! so hovering globals (`beforeEach`, `vars`, `expect`), member methods (`req.setHeader`,
//! `res.json`, `expect(...).toBeOneOf`), or leading directives (`// @timeout`, `// @memory`)
//! incurs zero per-frame re-lexing or disk I/O.

use crate::{editor::HighlightCache, theme::Palette, variable_tooltip::byte_offset_at_pointer};
use eframe::egui;
use posterman_core::{
    highlight::{Span, TokenKind},
    script::catalog::{self, ApiDoc, ApiReceiver, DirectiveDoc},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JsHoverDoc {
    Api(&'static ApiDoc),
    Directive(&'static DirectiveDoc),
}

/// Show a Posterman JS API or directive tooltip when the pointer hovers a known symbol.
#[allow(dead_code)]
pub fn show(
    ui: &mut egui::Ui,
    output: &egui::text_edit::TextEditOutput,
    cache: &HighlightCache,
    text: &str,
) {
    if !output.response.hovered() {
        return;
    }
    if !cache.matches_galley(&output.galley) || output.galley.job.text.len() != text.len() {
        return;
    }
    let Some(pointer) = ui.ctx().pointer_hover_pos() else {
        return;
    };
    let byte_offset = byte_offset_at_pointer(&output.galley, output.galley_pos, pointer, cache);
    show_for_byte(
        &output.response,
        output.galley.job.text.as_str(),
        cache.spans(),
        byte_offset,
    );
}

/// Show a Posterman JS API or directive tooltip for a precomputed hovered byte offset
/// (used by the retained `code_editor` widget).
pub fn show_for_byte(
    response: &egui::Response,
    text: &str,
    spans: &[Span],
    byte_offset: Option<usize>,
) {
    if !response.hovered() {
        return;
    }
    let Some(byte_offset) = byte_offset else {
        return;
    };
    let Some(doc) = resolve_hover_doc(text, spans, byte_offset) else {
        return;
    };
    let _ = response.clone().on_hover_ui_at_pointer(|ui| {
        ui.set_max_width(360.0);
        match doc {
            JsHoverDoc::Api(api) => render_api_tooltip(ui, api),
            JsHoverDoc::Directive(dir) => render_directive_tooltip(ui, dir),
        }
    });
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

/// Resolve the Posterman JS API or directive doc covering `byte_offset` in `text`.
pub(crate) fn resolve_hover_doc(
    text: &str,
    spans: &[Span],
    byte_offset: usize,
) -> Option<JsHoverDoc> {
    let span_idx = span_index_at_byte(spans, byte_offset)?;
    let span = &spans[span_idx];
    let raw = text.get(span.range.clone())?;

    if span.kind == TokenKind::Comment {
        let rest = raw.trim_start().strip_prefix("//")?.trim_start();
        for name in ["@timeout", "@memory"] {
            if let Some(after) = rest.strip_prefix(name)
                && (after.is_empty() || after.starts_with(char::is_whitespace))
            {
                return catalog::lookup_directive(name).map(JsHoverDoc::Directive);
            }
        }
        return None;
    }

    if matches!(span.kind, TokenKind::String | TokenKind::Number) {
        return None;
    }

    let (ident_start, ident_end) = ident_range_at(text, byte_offset)?;
    let ident = text.get(ident_start..ident_end)?;

    if let Some(dot_pos) = prev_code_byte(text, spans, ident_start)
        && text.as_bytes()[dot_pos] == b'.'
    {
        let receiver = resolve_member_receiver(text, spans, dot_pos)?;
        return catalog::lookup_member(receiver, ident).map(JsHoverDoc::Api);
    }

    catalog::lookup_global(ident).map(JsHoverDoc::Api)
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

fn ident_range_at(text: &str, byte_offset: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    if byte_offset >= bytes.len() || !is_js_ident_continue(bytes[byte_offset]) {
        return None;
    }
    let mut start = byte_offset;
    while start > 0 && is_js_ident_continue(bytes[start - 1]) {
        start -= 1;
    }
    if !is_js_ident_start(bytes[start]) {
        return None;
    }
    let mut end = byte_offset + 1;
    while end < bytes.len() && is_js_ident_continue(bytes[end]) {
        end += 1;
    }
    Some((start, end))
}

/// Upper bound on backward byte scans during hover resolution so huge minified lines
/// never stall pointer hover frames.
const MAX_BACKSCAN_BYTES: usize = 2048;

/// Step backward from `before_pos` skipping ASCII whitespace and `TokenKind::Comment` spans.
fn prev_code_byte(text: &str, spans: &[Span], mut pos: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let floor = pos.saturating_sub(MAX_BACKSCAN_BYTES);
    while pos > floor {
        pos -= 1;
        if bytes[pos].is_ascii_whitespace() {
            continue;
        }
        if let Some(idx) = span_index_at_byte(spans, pos)
            && spans[idx].kind == TokenKind::Comment
        {
            pos = spans[idx].range.start;
            continue;
        }
        return Some(pos);
    }
    None
}

fn resolve_member_receiver(text: &str, spans: &[Span], dot_pos: usize) -> Option<ApiReceiver> {
    let prev_pos = prev_code_byte(text, spans, dot_pos)?;
    let prev_byte = text.as_bytes()[prev_pos];

    if is_js_ident_continue(prev_byte) {
        let (start, end) = ident_range_at(text, prev_pos)?;
        let prev_ident = text.get(start..end)?;
        if let Some(receiver) = ApiReceiver::from_ident(prev_ident) {
            // Ensure it's not itself a property of some unrelated object (`foo.req.method`).
            if let Some(before) = prev_code_byte(text, spans, start)
                && text.as_bytes()[before] == b'.'
            {
                return None;
            }
            return Some(receiver);
        }
        // `expect(...).not.<matcher>`
        if prev_ident == "not"
            && let Some(prev_dot) = prev_code_byte(text, spans, start)
            && text.as_bytes()[prev_dot] == b'.'
            && is_expect_call_before(text, spans, prev_dot)
        {
            return Some(ApiReceiver::Expect);
        }
        return None;
    }

    // `expect(...).<matcher>`
    if prev_byte == b')' && is_expect_call_before(text, spans, dot_pos) {
        return Some(ApiReceiver::Expect);
    }

    None
}

fn is_expect_call_before(text: &str, spans: &[Span], dot_pos: usize) -> bool {
    let Some(close_pos) = prev_code_byte(text, spans, dot_pos) else {
        return false;
    };
    let bytes = text.as_bytes();
    if bytes[close_pos] != b')' {
        return false;
    }
    let mut depth = 1usize;
    let mut pos = close_pos;
    let floor = close_pos.saturating_sub(MAX_BACKSCAN_BYTES);
    while pos > floor {
        pos -= 1;
        if let Some(idx) = span_index_at_byte(spans, pos)
            && matches!(spans[idx].kind, TokenKind::Comment | TokenKind::String)
        {
            pos = spans[idx].range.start;
            continue;
        }
        match bytes[pos] {
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth == 0 {
                    let Some(callee_end) = prev_code_byte(text, spans, pos) else {
                        return false;
                    };
                    let Some((start, end)) = ident_range_at(text, callee_end) else {
                        return false;
                    };
                    return text.get(start..end) == Some("expect");
                }
            }
            _ => {}
        }
    }
    false
}

fn is_js_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || matches!(b, b'_' | b'$')
}

fn is_js_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$')
}

#[cfg(test)]
mod tests {
    use super::*;
    use posterman_core::highlight::js_spans;

    #[test]
    fn resolves_globals_members_expect_chains_and_directives() {
        let src = r#"// @timeout 1500
// @memory 32
beforeEach((req, ctx) => {
  req.setHeader("X-Id", crypto.uuid());
  const tok = vars.require("token");
  expect(res.json().roles).not.toContain("guest");
  expect(res.status).toBeOneOf([200, 201]);
});
"#;
        let spans = js_spans(src);

        let at = |needle: &str| src.find(needle).unwrap();
        assert!(matches!(
            resolve_hover_doc(src, &spans, at("@timeout")),
            Some(JsHoverDoc::Directive(d)) if d.name == "@timeout"
        ));
        assert!(matches!(
            resolve_hover_doc(src, &spans, at("@memory")),
            Some(JsHoverDoc::Directive(d)) if d.name == "@memory"
        ));
        assert!(matches!(
            resolve_hover_doc(src, &spans, at("beforeEach")),
            Some(JsHoverDoc::Api(a)) if a.name == "beforeEach"
        ));
        assert!(matches!(
            resolve_hover_doc(src, &spans, at("setHeader")),
            Some(JsHoverDoc::Api(a)) if a.receiver == ApiReceiver::Req && a.name == "setHeader"
        ));
        assert!(matches!(
            resolve_hover_doc(src, &spans, at("uuid")),
            Some(JsHoverDoc::Api(a)) if a.receiver == ApiReceiver::Crypto && a.name == "uuid"
        ));
        assert!(matches!(
            resolve_hover_doc(src, &spans, at("require")),
            Some(JsHoverDoc::Api(a)) if a.receiver == ApiReceiver::Vars && a.name == "require"
        ));
        assert!(matches!(
            resolve_hover_doc(src, &spans, at("toContain")),
            Some(JsHoverDoc::Api(a)) if a.receiver == ApiReceiver::Expect && a.name == "toContain"
        ));
        assert!(matches!(
            resolve_hover_doc(src, &spans, at("toBeOneOf")),
            Some(JsHoverDoc::Api(a)) if a.receiver == ApiReceiver::Expect && a.name == "toBeOneOf"
        ));
        // Unrelated property with same name as a global should not resolve as global.
        let other = "obj.request('x');";
        let other_spans = js_spans(other);
        assert!(resolve_hover_doc(other, &other_spans, other.find("request").unwrap()).is_none());
    }

    #[test]
    fn hover_ignores_strings_comments_nested_receivers_and_bounds_long_lines() {
        let src = r#"
const s = "req.setHeader";
// req.setHeader is in a comment
foo.req.setHeader("a", "b");
req.unknownHelper();
expect(fn(a, "()")).toEqual(1);
"#;
        let spans = js_spans(src);
        assert!(resolve_hover_doc(src, &spans, src.find("req.setHeader").unwrap() + 4).is_none());
        let comment_pos = src.find("in a comment").unwrap() - 6;
        assert!(resolve_hover_doc(src, &spans, comment_pos).is_none());
        let nested_pos = src.find("foo.req.setHeader").unwrap() + 8;
        assert!(resolve_hover_doc(src, &spans, nested_pos).is_none());
        let unknown_pos = src.find("unknownHelper").unwrap();
        assert!(resolve_hover_doc(src, &spans, unknown_pos).is_none());
        let nested_expect = src.find("toEqual").unwrap();
        assert!(matches!(
            resolve_hover_doc(src, &spans, nested_expect),
            Some(JsHoverDoc::Api(a)) if a.receiver == ApiReceiver::Expect && a.name == "toEqual"
        ));

        // Exceeding MAX_BACKSCAN_BYTES inside `expect(...)` cleanly bails out instead of scanning forever.
        let huge = format!("expect({}).toBe(1);", "a".repeat(MAX_BACKSCAN_BYTES + 128));
        let huge_spans = js_spans(&huge);
        assert!(resolve_hover_doc(&huge, &huge_spans, huge.find("toBe").unwrap()).is_none());
    }
}
