//! UI-agnostic cURL import (POSIX/cmd/PowerShell shell lexer + flag parser) and
//! POSIX shell cURL export for `.http` requests.

mod export;
mod parse;
mod shell;

use crate::parser::{HttpBlockFormat, Request};

pub use export::export_request_as_curl;
pub use parse::parse_curl;

/// Maximum accepted length of a pasted cURL command (8 MiB, matching the workspace text cap).
pub const MAX_CURL_INPUT_BYTES: usize = crate::fs_safe::MAX_TEXT_FILE_BYTES as usize;

/// Options controlling how [`parse_curl`] normalizes an imported cURL command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CurlParseOptions {
    /// Pretty-print valid JSON request bodies (preserving key order and numeric precision).
    pub pretty_json: bool,
}

impl Default for CurlParseOptions {
    fn default() -> Self {
        Self { pretty_json: true }
    }
}

/// Result of parsing a pasted cURL command into a ReqDeck [`Request`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CurlImportResult {
    pub request: Request,
    pub suggested_title: String,
    pub suggested_filename: String,
    pub warnings: Vec<String>,
    /// `true` when literal credentials (`-u`, `--oauth2-bearer`, `Authorization`,
    /// `Proxy-Authorization`, `Cookie`, `X-API-Key`, `Api-Key` without `{{...}}`)
    /// were detected in the imported command.
    pub contains_credentials: bool,
}

/// Result of exporting a [`Request`] as a POSIX shell `curl` command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CurlExportResult {
    pub command: String,
    /// `true` when exporting resolved any secret-named variable from `env/*.env`,
    /// `Session`, or `$env.*` (directly or transitively).
    pub used_secrets: bool,
    pub warnings: Vec<String>,
}

/// Format an imported [`Request`] as a canonical `.http` block with `title` and `eol`.
pub fn format_imported_http_block(request: &Request, title: &str, eol: &str) -> String {
    let trimmed = title.trim();
    request.format_http_block(&HttpBlockFormat {
        title: (!trimmed.is_empty()).then_some(trimmed),
        eol,
        ..HttpBlockFormat::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn arb_method() -> impl Strategy<Value = String> {
        prop_oneof![
            Just("GET".to_owned()),
            Just("POST".to_owned()),
            Just("PUT".to_owned()),
            Just("PATCH".to_owned()),
            Just("DELETE".to_owned()),
            Just("HEAD".to_owned()),
            Just("OPTIONS".to_owned()),
            Just("PROPFIND".to_owned()),
        ]
    }

    fn arb_url() -> impl Strategy<Value = String> {
        prop_oneof![
            "[a-z]{1,10}".prop_map(|p| format!("https://example.test/{p}")),
            ("[a-z]{1,8}", "[a-z0-9]{1,8}", "[a-z0-9_.-]{1,8}")
                .prop_map(|(p, k, v)| format!("https://example.test/{p}?{k}={v}")),
            Just("https://{{host}}/items/{{id}}".to_owned()),
        ]
    }

    fn arb_header_name() -> impl Strategy<Value = String> {
        prop_oneof![
            Just("Accept".to_owned()),
            Just("Content-Type".to_owned()),
            Just("X-Custom".to_owned()),
            Just("X-Empty".to_owned()),
            Just("Authorization".to_owned()),
        ]
    }

    fn arb_header_value() -> impl Strategy<Value = String> {
        prop::string::string_regex("[A-Za-z0-9 ._:/=+'\"-]{0,30}")
            .unwrap()
            .prop_map(|s| s.trim().to_owned())
    }

    fn arb_body() -> impl Strategy<Value = Option<String>> {
        prop_oneof![
            Just(None),
            Just(Some(r#"{"msg":"it's \"ok\"","n":123}"#.to_owned())),
            Just(Some("@literal-leading-at".to_owned())),
            Just(Some("line1\nline2\nline3".to_owned())),
            Just(Some("with\ttab\r\ncrlf".to_owned())),
            prop::string::string_regex("[A-Za-z0-9 '\"$\\{}@!&\n\t]{1,60}")
                .unwrap()
                .prop_map(Some),
        ]
    }

    proptest! {
        #[test]
        fn export_then_parse_round_trips_arbitrary_requests(
            method in arb_method(),
            url in arb_url(),
            version in prop_oneof![
                Just(None),
                Just(Some("HTTP/1.0".to_owned())),
                Just(Some("HTTP/1.1".to_owned())),
                Just(Some("HTTP/2".to_owned())),
            ],
            headers in prop::collection::vec((arb_header_name(), arb_header_value()), 0..4),
            body in arb_body(),
        ) {
            // Avoid generating conflicting Content-Type for multipart in random test.
            let headers: Vec<(String, String)> = headers
                .into_iter()
                .filter(|(k, v)| {
                    !(k.eq_ignore_ascii_case("content-type")
                        && v.to_ascii_lowercase().contains("multipart"))
                })
                .collect();

            // Avoid body directives (`< path`) in inline random bodies.
            let body = body.filter(|b| crate::body::parse_whole_body_file_directive(b).is_none());

            let req = Request {
                method: method.clone(),
                url: url.clone(),
                version: version.clone(),
                headers: headers.clone(),
                body: body.clone(),
            };
            let exported = export_request_as_curl(&req, None, false);
            let parsed = parse_curl(
                &exported.command,
                &CurlParseOptions { pretty_json: false },
            )
            .expect("exported curl must always parse cleanly");

            prop_assert_eq!(parsed.request.method, method);
            prop_assert_eq!(parsed.request.url, url);
            prop_assert_eq!(parsed.request.version, version);

            // Normalize expected body the same way export does (strip one trailing newline, CRLF -> LF).
            let expected_body = body.as_deref().and_then(|b| {
                let stripped = b
                    .strip_suffix("\r\n")
                    .or_else(|| b.strip_suffix('\n'))
                    .unwrap_or(b);
                let normalized = stripped.replace("\r\n", "\n");
                (!normalized.is_empty()).then_some(normalized)
            });
            prop_assert_eq!(parsed.request.body, expected_body);

            // All explicit headers must survive round-trip in order (parser may append default
            // Content-Type: application/x-www-form-urlencoded when body is present without one).
            let has_ct = headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
            if has_ct || req.body.is_none() {
                prop_assert_eq!(parsed.request.headers, headers);
            } else {
                prop_assert!(parsed.request.headers.starts_with(&headers));
                prop_assert!(parsed.request.headers.len() <= headers.len() + 1);
            }
        }
    }
}
