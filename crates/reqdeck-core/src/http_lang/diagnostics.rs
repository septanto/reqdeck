//! Live syntax and structural diagnostics for `.http` files in Raw mode.
//!
//! Strictly reports syntax and structural issues (malformed requests, duplicate `# @name` IDs,
//! unclosed `{{` placeholders, malformed `{{$env...}}` or response-reference syntax, malformed
//! multipart bodies, and invalid literal JSON bodies). Intentionally does not flag undefined
//! `{{variable}}` names or uncached response references.

pub use crate::script::diagnostics::DiagnosticSeverity;
use crate::{
    body::{extract_multipart_boundary, parse_multipart_body, parse_whole_body_file_directive},
    code_editor::LineIndex,
    env,
    highlight::headers_json_content_type,
    parser::{Document, HttpLineKind, parse_name_directive, scan_http_lines},
    response_ref::ResponseRef,
};
use std::collections::BTreeSet;

/// A single syntax or structural diagnostic for a `.http` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpDiagnostic {
    /// 1-based line number.
    pub line: usize,
    pub severity: DiagnosticSeverity,
    pub code: &'static str,
    pub message: String,
}

/// Analyze `source` (and its already-parsed [`Document`]) for syntax and structural diagnostics.
pub fn analyze(source: &str, doc: &Document) -> Vec<HttpDiagnostic> {
    let mut diags = Vec::new();
    let line_index = LineIndex::from_text(source);

    check_blocks(source, doc, &line_index, &mut diags);
    check_placeholders(source, &mut diags);

    diags.sort_by(|a, b| {
        a.line
            .cmp(&b.line)
            .then_with(|| a.severity.cmp(&b.severity))
            .then_with(|| a.code.cmp(b.code))
            .then_with(|| a.message.cmp(&b.message))
    });
    diags.dedup_by(|a, b| a.line == b.line && a.code == b.code && a.message == b.message);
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

        // 4. Literal JSON body syntax check (skipping file directives and `{{...}}` templates).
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
