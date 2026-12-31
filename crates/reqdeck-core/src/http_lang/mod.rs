//! UI-agnostic `.http` language intelligence for Raw-mode editing:
//! canonical syntax/header/snippet catalog, context-aware autocomplete,
//! and live syntax/structural diagnostics.

pub mod catalog;
pub mod complete;
pub mod diagnostics;
pub mod hover;

use crate::{
    code_editor::{LineIndex, clamp_to_char_boundary},
    highlight::{Span, TokenKind},
    parser::{HttpBlockScanner, HttpLineKind},
    response_ref::ResponseRef,
};
use std::collections::BTreeSet;

/// Scan lexed `.http` spans for undefined `{{var}}` placeholders (excluding valid `$env.*`
/// and response-ref placeholders), returning `(deduped_0_based_lines, unique_name_count)`.
pub fn undefined_variables(
    text: &str,
    spans: &[Span],
    line_index: &LineIndex,
) -> (Vec<usize>, usize) {
    let mut names = BTreeSet::new();
    let mut lines = Vec::new();
    for span in spans {
        if span.kind == TokenKind::MissingVariable
            && let Some(name) = text
                .get(span.range.clone())
                .and_then(|raw| raw.strip_prefix("{{")?.strip_suffix("}}"))
                .map(str::trim)
            && !name.is_empty()
            && crate::env::parse_process_env_ref(name).is_ok()
            && matches!(ResponseRef::parse(name), Ok(None))
        {
            names.insert(name);
            lines.push(line_index.byte_to_line(span.range.start));
        }
    }
    lines.dedup();
    (lines, names.len())
}

/// Sniff whether a non-empty `.http` body line starts a literal JSON object or array
/// (returning `None` for blank lines so callers keep inspecting subsequent lines).
pub(crate) fn sniff_json_body_line(line: &str) -> Option<bool> {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        None
    } else {
        Some(!trimmed.starts_with("{{") && trimmed.starts_with(['{', '[']))
    }
}

/// Returns `true` when `byte_offset` sits inside a JSON request body of a `.http` document
/// (either declared via a JSON `Content-Type` header or sniffed from a leading `{`/`[`).
///
/// Used by the Raw editor to enable JSON delimiter auto-pairing (`{}`, `[]`, `""`) without
/// interfering with URLs, headers, comments, or plain-text/multipart bodies.
pub fn is_cursor_in_json_body(source: &str, byte_offset: usize) -> bool {
    let cursor = clamp_to_char_boundary(source, byte_offset);
    let mut scanner = HttpBlockScanner::new(source);

    while let Some((line, _)) = scanner.next_line() {
        let line_start = line.offset;
        let line_end = line.offset + line.text.len();

        if line.kind == HttpLineKind::Body {
            let in_line = if line.text.ends_with('\n') {
                cursor >= line_start && cursor < line_end
            } else {
                cursor >= line_start && cursor <= line_end
            };
            if in_line {
                return scanner.body_is_json() == Some(true);
            }
        } else if cursor < line_end {
            return false;
        }
    }

    // Caret at EOF right after a blank body separator with JSON Content-Type.
    scanner.in_body() && scanner.body_is_json() == Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_json_body_by_content_type_and_sniffing() {
        let src = "POST https://api.test/users\nContent-Type: application/json\n\n";
        assert!(!is_cursor_in_json_body(src, 5));
        assert!(!is_cursor_in_json_body(
            src,
            src.find("Content-Type").unwrap()
        ));
        assert!(is_cursor_in_json_body(src, src.len()));

        let sniffed = "POST https://api.test/users\n\n{\"ok\": true}\n";
        assert!(is_cursor_in_json_body(
            sniffed,
            sniffed.find("\"ok\"").unwrap()
        ));

        let plain = "POST https://api.test/users\nContent-Type: text/plain\n\nhello\n";
        assert!(!is_cursor_in_json_body(plain, plain.find("hello").unwrap()));

        let multipart =
            "POST https://api.test/upload\nContent-Type: multipart/form-data; boundary=b\n\n--b\n";
        assert!(!is_cursor_in_json_body(
            multipart,
            multipart.find("--b").unwrap()
        ));

        // Column 0 of the next `###` separator immediately after a JSON body is NOT in JSON body.
        let next_block = "POST https://api.test/a\nContent-Type: application/json\n\n{\"a\":1}\n### Next\nGET https://api.test/b\n";
        assert!(!is_cursor_in_json_body(
            next_block,
            next_block.find("### Next").unwrap()
        ));
    }
}
