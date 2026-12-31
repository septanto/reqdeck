//! UI-agnostic hover documentation resolution for ReqDeck's JavaScript scripting API.
//!
//! Operates on pre-lexed [`Span`] slices from `highlight::js_spans` so hovering globals
//! (`beforeEach`, `vars`, `expect`), member methods (`req.setHeader`, `res.json`,
//! `expect(...).toBeOneOf`), or leading directives (`// @timeout`, `// @memory`)
//! incurs zero per-frame re-lexing or disk I/O.

use crate::{
    highlight::{Span, TokenKind, is_js_ident_continue, is_js_ident_start, span_at_byte},
    script::{
        catalog::{self, ApiDoc, DirectiveDoc},
        complete::{resolve_member_receiver_bounded, skip_trivia_backward_bounded},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsHoverDoc {
    Api(&'static ApiDoc),
    Directive(&'static DirectiveDoc),
}

/// Upper bound on backward byte scans during hover resolution so huge minified lines
/// never stall pointer hover frames.
const MAX_BACKSCAN_BYTES: usize = 2048;

/// Resolve the ReqDeck JS API or directive doc covering `byte_offset` in `text`.
pub fn resolve_hover_doc(text: &str, spans: &[Span], byte_offset: usize) -> Option<JsHoverDoc> {
    let (_, span) = span_at_byte(spans, byte_offset)?;
    let raw = text.get(span.range.clone())?;

    if span.kind == TokenKind::Comment {
        if !is_leading_comment_line(text, span.range.start) {
            return None;
        }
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

    let before_ident =
        skip_trivia_backward_bounded(text, ident_start, spans, Some(MAX_BACKSCAN_BYTES));
    if before_ident > 0 && text.as_bytes()[before_ident - 1] == b'.' {
        let (receiver, _) = resolve_member_receiver_bounded(
            text,
            ident_start,
            spans,
            None,
            Some(MAX_BACKSCAN_BYTES),
        )?;
        return catalog::lookup_member(receiver, ident).map(JsHoverDoc::Api);
    }

    catalog::lookup_global(ident).map(JsHoverDoc::Api)
}

fn is_leading_comment_line(text: &str, span_start: usize) -> bool {
    let prefix = text.get(..span_start).unwrap_or("");
    let prefix = crate::strip_utf8_bom(prefix);
    prefix.lines().all(|line| {
        let trimmed = line.trim();
        trimmed.is_empty() || trimmed.starts_with("//")
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{highlight::js_spans, script::catalog::ApiReceiver};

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

        // Directive-like comments after executable code must not resolve as directives.
        let body_comment = "beforeEach(() => {});\n// @timeout 500\n";
        let body_spans = js_spans(body_comment);
        assert!(
            resolve_hover_doc(
                body_comment,
                &body_spans,
                body_comment.find("@timeout").unwrap()
            )
            .is_none()
        );

        // Renamed hook parameters resolve via enclosing callback scope.
        let aliased = "beforeEach((r, c) => {\n  r.setHeader('X', '1');\n  c.requestName;\n});";
        let aliased_spans = js_spans(aliased);
        assert!(matches!(
            resolve_hover_doc(aliased, &aliased_spans, aliased.find("setHeader").unwrap()),
            Some(JsHoverDoc::Api(a)) if a.receiver == ApiReceiver::Req && a.name == "setHeader"
        ));
        assert!(matches!(
            resolve_hover_doc(aliased, &aliased_spans, aliased.find("requestName").unwrap()),
            Some(JsHoverDoc::Api(a)) if a.receiver == ApiReceiver::Ctx && a.name == "requestName"
        ));

        // Exceeding MAX_BACKSCAN_BYTES inside `expect(...)` cleanly bails out instead of scanning forever.
        let huge = format!("expect({}).toBe(1);", "a".repeat(MAX_BACKSCAN_BYTES + 128));
        let huge_spans = js_spans(&huge);
        assert!(resolve_hover_doc(&huge, &huge_spans, huge.find("toBe").unwrap()).is_none());
    }
}
