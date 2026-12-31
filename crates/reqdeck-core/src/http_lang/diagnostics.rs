//! Live syntax and structural diagnostics for `.http` files in Raw mode.
//!
//! Strictly reports syntax and structural issues (malformed requests, duplicate `# @name` IDs,
//! unclosed `{{` placeholders, malformed `{{$env...}}` or response-reference syntax, malformed
//! multipart bodies, and invalid literal JSON bodies). Intentionally does not flag undefined
//! `{{variable}}` names or uncached response references.

pub use crate::code_editor::diagnostics::DiagnosticSeverity;
use crate::{
    body::{extract_multipart_boundary, parse_multipart_body, parse_whole_body_file_directive},
    code_editor::{
        LineIndex,
        diagnostics::{Diagnostic, sort_and_dedup_diagnostics},
    },
    env,
    http_lang::catalog,
    parser::{Document, HttpLineKind, parse_name_directive, scan_http_lines},
    response_format::{ResponseFormat, header_format, headers_json_content_type},
    response_ref::ResponseRef,
};
use std::collections::BTreeSet;

/// A single syntax or structural diagnostic for a `.http` file.
pub type HttpDiagnostic = Diagnostic;

/// Analyze `source` (and its already-parsed [`Document`]) for syntax and structural diagnostics.
pub fn analyze(source: &str, doc: &Document) -> Vec<HttpDiagnostic> {
    let mut diags = Vec::new();
    let line_index = LineIndex::from_text(source);

    check_blocks(source, doc, &line_index, &mut diags);
    check_placeholders(source, &mut diags);

    sort_and_dedup_diagnostics(&mut diags);
    diags
}

fn check_blocks(
    source: &str,
    doc: &Document,
    line_index: &LineIndex,
    diags: &mut Vec<HttpDiagnostic>,
) {
    let mut seen_names: BTreeSet<&str> = BTreeSet::new();

    for block in &doc.blocks {
        // 1. Parser errors (malformed request line, bad HTTP version, broken header, invalid @name, empty block).
        if let Err(err) = &block.request {
            let line = extract_parser_error_line(err).unwrap_or(block.lines.start + 1);
            diags.push(HttpDiagnostic {
                line,
                severity: DiagnosticSeverity::Error,
                code: "http.parse",
                message: err.clone(),
            });
            continue;
        }

        // 2. Duplicate `# @name` across blocks in the same file.
        if let Some(id) = block.request_id.as_deref()
            && !seen_names.insert(id)
        {
            let line = find_name_directive_line(source, block.body_bytes.clone(), line_index)
                .unwrap_or(block.body_start_line + 1);
            diags.push(HttpDiagnostic {
                line,
                severity: DiagnosticSeverity::Warning,
                code: "http.duplicate-name",
                message: format!(
                    "Duplicate `# @name {id}` in this file; later responses will overwrite earlier cached entries."
                ),
            });
        }

        let (Ok(req), Some(layout)) = (&block.request, &block.layout) else {
            continue;
        };

        // 3. Multipart body structure validation.
        if let Some(boundary) = extract_multipart_boundary(&req.headers) {
            let body_line = layout
                .body_bytes
                .as_ref()
                .map(|r| line_index.byte_to_line(r.start) + 1)
                .or_else(|| {
                    layout
                        .body_separator
                        .as_ref()
                        .map(|r| line_index.byte_to_line(r.start) + 1)
                })
                .unwrap_or(block.body_start_line + 1);
            let body_text = req.body.as_deref().unwrap_or("");
            if let Err(err) = parse_multipart_body(body_text, &boundary) {
                diags.push(HttpDiagnostic {
                    line: body_line,
                    severity: DiagnosticSeverity::Error,
                    code: "http.multipart",
                    message: format!("Invalid multipart body: {err}"),
                });
            }
            continue;
        }

        // 4. Warn when a blank/whitespace line pushes a likely HTTP header into the body.
        if let Some(body_range) = layout.body_bytes.as_ref()
            && let Some((line, header_name)) =
                detect_header_in_body(source, body_range.clone(), &req.headers, line_index)
        {
            let between = if req.headers.is_empty() {
                "between the request line and headers"
            } else {
                "between headers"
            };
            diags.push(HttpDiagnostic {
                line,
                severity: DiagnosticSeverity::Warning,
                code: "http.header-in-body",
                message: format!(
                    "Header `{header_name}` is after a blank line and will be sent as the request body; remove the blank line {between}."
                ),
            });
            continue;
        }

        // 5. Literal JSON body syntax check (skipping file directives and `{{...}}` templates).
        if let (Some(body_text), Some(body_range)) =
            (req.body.as_deref(), layout.body_bytes.as_ref())
        {
            let trimmed = body_text.trim();
            if trimmed.is_empty()
                || parse_whole_body_file_directive(body_text).is_some()
                || body_text.contains("{{")
            {
                continue;
            }
            let explicit_json = headers_json_content_type(&req.headers);
            let sniffed_json = explicit_json.is_none() && trimmed.starts_with(['{', '[']);
            if (explicit_json == Some(true) || sniffed_json)
                && let Err(err) = serde_json::from_str::<serde_json::Value>(body_text)
            {
                let body_start_line = line_index.byte_to_line(body_range.start) + 1;
                let line = body_start_line + err.line().saturating_sub(1);
                let severity = if explicit_json == Some(true) {
                    DiagnosticSeverity::Error
                } else {
                    DiagnosticSeverity::Warning
                };
                diags.push(HttpDiagnostic {
                    line,
                    severity,
                    code: "http.invalid-json",
                    message: format!("Invalid JSON body: {err}"),
                });
            }
        }
    }
}

fn check_placeholders(source: &str, diags: &mut Vec<HttpDiagnostic>) {
    for line in scan_http_lines(source) {
        match line.kind {
            HttpLineKind::Separator
            | HttpLineKind::PreambleComment
            | HttpLineKind::HeaderComment
            | HttpLineKind::PreambleBlank
            | HttpLineKind::BodySeparator => continue,
            HttpLineKind::PreambleVariable
            | HttpLineKind::RequestLine
            | HttpLineKind::QueryContinuation
            | HttpLineKind::Header
            | HttpLineKind::Body => {}
        }

        scan_line_placeholders(line.text, line.line_number, diags);
    }
}

fn scan_line_placeholders(line_text: &str, line_number: usize, diags: &mut Vec<HttpDiagnostic>) {
    let content = line_text.trim_end_matches(['\r', '\n']);
    let mut rest = content;
    while let Some(open) = rest.find("{{") {
        let after = &rest[open + 2..];
        let Some(close) = after.find("}}") else {
            diags.push(HttpDiagnostic {
                line: line_number,
                severity: DiagnosticSeverity::Error,
                code: "http.unclosed-var",
                message: "Unclosed `{{` variable placeholder.".to_owned(),
            });
            return;
        };
        let expr = after[..close].trim();
        if expr.is_empty() {
            diags.push(HttpDiagnostic {
                line: line_number,
                severity: DiagnosticSeverity::Error,
                code: "http.empty-var",
                message: "Empty `{{}}` placeholder.".to_owned(),
            });
        } else {
            match env::parse_process_env_ref(expr) {
                Ok(Some(_)) => {}
                Err(err) => {
                    diags.push(HttpDiagnostic {
                        line: line_number,
                        severity: DiagnosticSeverity::Error,
                        code: "http.invalid-env-ref",
                        message: format!("Invalid process environment reference: {err}"),
                    });
                }
                Ok(None) => {
                    if let Err(err) = ResponseRef::parse(expr) {
                        diags.push(HttpDiagnostic {
                            line: line_number,
                            severity: DiagnosticSeverity::Error,
                            code: "http.invalid-response-ref",
                            message: format!("Invalid response reference: {err}"),
                        });
                    }
                }
            }
        }
        rest = &after[close + 2..];
    }
}

fn extract_parser_error_line(message: &str) -> Option<usize> {
    let rest = message.strip_prefix("Line ")?;
    let digits_end = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_end == 0 {
        return None;
    }
    rest[..digits_end].parse::<usize>().ok().filter(|&n| n > 0)
}

/// Detect a flush-left HTTP header line sitting at the start of the request body
/// (typically because a blank/whitespace-only line was inserted beneath the request line
/// or between headers). Returns `(1-based line number, header name)` when confident.
fn detect_header_in_body<'a>(
    source: &'a str,
    body_range: std::ops::Range<usize>,
    headers: &[(String, String)],
    line_index: &LineIndex,
) -> Option<(usize, &'a str)> {
    // Skip YAML, plain-text, and Markdown bodies where `Key: value` lines are normal content.
    if !headers.is_empty() {
        if matches!(header_format(headers), Some(ResponseFormat::Yaml)) {
            return None;
        }
        if let Some(ct) = crate::response_format::header_content_type(headers) {
            let media = crate::response_format::media_type(ct);
            if media.eq_ignore_ascii_case("text/plain")
                || media.eq_ignore_ascii_case("text/markdown")
            {
                return None;
            }
        }
    }

    let slice = source.get(body_range.clone())?;
    let mut offset = body_range.start;
    for raw_line in slice.split_inclusive('\n') {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() {
            offset += raw_line.len();
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            return None;
        }
        let (name, value) = line.split_once(':')?;
        let trimmed_value = value.trim_start();
        if trimmed_value.starts_with("//") {
            return None;
        }
        let mut chars = name.chars();
        let valid_name = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '-');
        if !valid_name {
            return None;
        }
        let confident = is_likely_request_header(name, headers.is_empty());
        return confident.then(|| (line_index.byte_to_line(offset) + 1, name));
    }
    None
}

fn is_likely_request_header(name: &str, no_existing_headers: bool) -> bool {
    const ALWAYS_CONFIDENT: &[&str] = &[
        "content-type",
        "authorization",
        "proxy-authorization",
        "accept",
        "accept-encoding",
        "accept-language",
        "cache-control",
        "cookie",
        "if-none-match",
        "if-modified-since",
        "if-match",
        "if-unmodified-since",
        "referer",
        "user-agent",
        "content-length",
        "content-encoding",
        "range",
    ];
    const NO_HEADER_EXTRA: &[&str] = &[
        "host",
        "origin",
        "connection",
        "from",
        "via",
        "forwarded",
        "dnt",
        "expect",
        "pragma",
        "te",
        "upgrade-insecure-requests",
    ];

    if name.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("x-"))
        || name
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("sec-"))
    {
        return true;
    }
    if ALWAYS_CONFIDENT
        .iter()
        .any(|h| name.eq_ignore_ascii_case(h))
    {
        return true;
    }
    if no_existing_headers {
        if NO_HEADER_EXTRA.iter().any(|h| name.eq_ignore_ascii_case(h)) {
            return true;
        }
        if !name.eq_ignore_ascii_case("content-disposition")
            && catalog::lookup_header(name).is_some()
        {
            return true;
        }
    }
    false
}

fn find_name_directive_line(
    source: &str,
    body_bytes: std::ops::Range<usize>,
    line_index: &LineIndex,
) -> Option<usize> {
    let slice = source.get(body_bytes.clone())?;
    let mut offset = body_bytes.start;
    for line in slice.split_inclusive('\n') {
        if parse_name_directive(line).is_some() {
            return Some(line_index.byte_to_line(offset) + 1);
        }
        offset += line.len();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_document;

    #[test]
    fn reports_parse_duplicate_name_placeholder_multipart_and_json_errors() {
        let src = r#"### Broken block
GET

### First
# @name dup
GET https://api.test/{{unclosed
X-Env: {{$env.}}
X-Ref: {{dup.response.}}

### Second
# @name dup
POST https://api.test/json
Content-Type: application/json

{
  "bad":
}

### Bad multipart
POST https://api.test/up
Content-Type: multipart/form-data; boundary=b

--b
Content-Disposition: form-data; name="a"

hi
"#;
        let doc = parse_document(src);
        let diags = analyze(src, &doc);
        let codes: Vec<&str> = diags.iter().map(|d| d.code).collect();

        assert!(codes.contains(&"http.parse"), "{diags:?}");
        assert!(codes.contains(&"http.unclosed-var"), "{diags:?}");
        assert!(codes.contains(&"http.invalid-env-ref"), "{diags:?}");
        assert!(codes.contains(&"http.invalid-response-ref"), "{diags:?}");
        assert!(codes.contains(&"http.duplicate-name"), "{diags:?}");
        assert!(codes.contains(&"http.invalid-json"), "{diags:?}");
        assert!(codes.contains(&"http.multipart"), "{diags:?}");
    }

    #[test]
    fn ignores_undefined_variables_uncached_refs_comments_and_templated_json() {
        let src = r#"# comment with {{unclosed
### Valid
# @name login
POST https://{{undefinedHost}}/items
Authorization: Bearer {{other.response.body.token}}
Content-Type: application/json

{
  "id": {{dynamicNumber}},
  "name": "{{userName}}"
}
"#;
        let doc = parse_document(src);
        let diags = analyze(src, &doc);
        assert!(
            diags.is_empty(),
            "undefined variables, uncached refs, comments, and templated JSON must not produce diagnostics: {diags:?}"
        );
    }

    #[test]
    fn warns_when_blank_line_pushes_header_into_request_body() {
        let cases = [
            (
                "POST https://api.test/oauth/token\n\nContent-Type: application/x-www-form-urlencoded\n\ngrant_type=client_credentials\n",
                3,
                "Content-Type",
                "between the request line and headers",
            ),
            (
                "GET https://api.test/me\n   \n\nAuthorization: Bearer {{tok}}\n",
                4,
                "Authorization",
                "between the request line and headers",
            ),
            (
                "POST https://api.test/items\nAccept: application/json\n\nContent-Type: application/json\n\n{}\n",
                4,
                "Content-Type",
                "between headers",
            ),
            (
                "GET https://api.test/data\n\nX-Api-Key: secret\n",
                3,
                "X-Api-Key",
                "between the request line and headers",
            ),
            (
                "GET https://api.test/home\n\nHost: api.test\n",
                3,
                "Host",
                "between the request line and headers",
            ),
        ];

        for (src, expected_line, expected_name, expected_between) in cases {
            let doc = parse_document(src);
            let diags = analyze(src, &doc);
            let hit = diags
                .iter()
                .find(|d| d.code == "http.header-in-body")
                .unwrap_or_else(|| {
                    panic!("expected http.header-in-body for:\n{src}\ngot {diags:?}")
                });
            assert_eq!(hit.severity, DiagnosticSeverity::Warning);
            assert_eq!(hit.line, expected_line, "src={src:?}");
            assert!(hit.message.contains(expected_name), "{}", hit.message);
            assert!(hit.message.contains(expected_between), "{}", hit.message);
            assert!(
                !diags.iter().any(|d| d.code == "http.invalid-json"),
                "should not also emit misleading invalid-json: {diags:?}"
            );
        }

        // No false positives on normal bodies, YAML, plain text, URLs, or indented lines.
        let clean_cases = [
            "POST https://api.test/oauth/token\nContent-Type: application/x-www-form-urlencoded\n\naudience=https://api.test\n",
            "POST https://api.test/json\nContent-Type: application/json\n\n{\"ok\": true}\n",
            "POST https://api.test/yaml\nContent-Type: application/yaml\n\nhost: localhost\nContent-Type: yaml\n",
            "POST https://api.test/txt\nContent-Type: text/plain\n\nContent-Type: literal text\n",
            "POST https://api.test/url\n\nhttps://example.test\n",
            "POST https://api.test/indented\n\n  Content-Type: application/json\n",
            "POST https://api.test/up\nContent-Type: multipart/form-data; boundary=b\n\n--b\nContent-Disposition: form-data; name=\"a\"\n\nhi\n--b--\n",
            "POST https://api.test/xml\nContent-Type: application/xml\n\n<root/>\n",
        ];
        for src in clean_cases {
            let doc = parse_document(src);
            let diags = analyze(src, &doc);
            assert!(
                !diags.iter().any(|d| d.code == "http.header-in-body"),
                "unexpected http.header-in-body for:\n{src}\ngot {diags:?}"
            );
        }
    }

    #[test]
    fn checks_placeholders_in_multipart_parts_after_binary_file_directive() {
        let src = r#"### Upload
POST https://api.test/upload
Content-Type: multipart/form-data; boundary=b

--b
Content-Disposition: form-data; name="file"; filename="a.bin"

< ./a.bin
--b
Content-Disposition: form-data; name="meta"

{{unclosed
--b--
"#;
        let doc = parse_document(src);
        let diags = analyze(src, &doc);
        assert!(
            diags
                .iter()
                .any(|d| d.code == "http.unclosed-var" && d.line == 12),
            "expected unclosed placeholder diagnostic in part after `< ./a.bin`, got {diags:?}"
        );
    }
}
