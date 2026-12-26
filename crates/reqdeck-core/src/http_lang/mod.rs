//! UI-agnostic `.http` language intelligence for Raw-mode editing:
//! canonical syntax/header/snippet catalog, context-aware autocomplete,
//! and live syntax/structural diagnostics.

pub mod catalog;
pub mod complete;
pub mod diagnostics;
pub mod hover;

use crate::{
    body::extract_multipart_boundary_from_value,
    code_editor::clamp_to_char_boundary,
    parser::{HttpLineKind, scan_http_lines},
    response_format::is_json_content_type,
};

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
    let mut json_ct: Option<bool> = None;
    let mut multipart_boundary: Option<String> = None;
    let mut in_body = false;
    let mut body_is_json: Option<bool> = None;

    for line in scan_http_lines(source) {
        let line_start = line.offset;
        let line_end = line.offset + line.text.len();

        match line.kind {
            HttpLineKind::Separator => {
                if cursor < line_end {
                    return false;
                }
                json_ct = None;
                multipart_boundary = None;
                in_body = false;
                body_is_json = None;
            }
            HttpLineKind::RequestLine => {
                json_ct = None;
                multipart_boundary = None;
                in_body = false;
                body_is_json = None;
                if cursor < line_end {
                    return false;
                }
            }
            HttpLineKind::Header => {
                if let Some(colon) = line.text.find(':')
                    && line.text[..colon]
                        .trim()
                        .eq_ignore_ascii_case("content-type")
                {
                    let val = line.text[colon + 1..].trim();
                    json_ct = is_json_content_type(val);
                    multipart_boundary = extract_multipart_boundary_from_value(val);
                }
                if cursor < line_end {
                    return false;
                }
            }
            HttpLineKind::BodySeparator => {
                in_body = true;
                body_is_json = if multipart_boundary.is_some() {
                    Some(false)
                } else {
                    json_ct
                };
                if cursor < line_end {
                    return false;
                }
            }
            HttpLineKind::Body => {
                if body_is_json.is_none() {
                    body_is_json = sniff_json_body_line(line.text);
                }
                let in_line = if line.text.ends_with('\n') {
                    cursor >= line_start && cursor < line_end
                } else {
                    cursor >= line_start && cursor <= line_end
                };
                if in_line {
                    return body_is_json == Some(true);
                }
            }
            HttpLineKind::PreambleComment
            | HttpLineKind::PreambleVariable
            | HttpLineKind::PreambleBlank
            | HttpLineKind::HeaderComment
            | HttpLineKind::QueryContinuation => {
                if cursor < line_end {
                    return false;
                }
            }
        }
    }

    // Caret at EOF right after a blank body separator with JSON Content-Type.
    in_body && body_is_json == Some(true)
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
