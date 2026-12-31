//! Multipart and file-backed (`< path`, `<@ path`) request body parsing and wire assembly.

use crate::fs_safe;
use anyhow::{Context, Result, bail};
use std::path::Path;

/// Maximum assembled request payload size (32 MiB).
pub const MAX_REQUEST_BYTES: u64 = 32 * 1024 * 1024;
const REQUEST_LIMIT_DESC: &str = "32 MiB request body limit";
const TEMPLATE_LIMIT_DESC: &str = "8 MiB template file limit";

/// File-reference directive kind in `.http` request bodies and multipart parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileDirectiveKind {
    /// `< path` — raw file bytes, never interpolated for `{{...}}`.
    Binary,
    /// `<@ path` — UTF-8 text file whose contents are interpolated for `{{...}}`.
    Template,
}

/// Parsed `< path` or `<@ path` file directive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileDirective<'a> {
    pub kind: FileDirectiveKind,
    pub path: &'a str,
}

/// Parsed multipart part content before variable interpolation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MultipartPartContent {
    Text(String),
    BinaryFile(String),
    TemplateFile(String),
}

/// A single part parsed from a `.http` `multipart/*` body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MultipartPart {
    pub headers: Vec<(String, String)>,
    pub content: MultipartPartContent,
}

/// Wire-ready body plan attached to [`crate::workspace::PreparedRequest`].
///
/// Inline text bodies remain in `Request.body` (`PreparedRequestBody::Inline`). Raw `< path`
/// file references and multipart payloads are materialized right before HTTP send so
/// `before` hooks can abort or modify headers without touching disk, and `req.setBody`
/// never interprets `< path` directives.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PreparedRequestBody {
    #[default]
    Inline,
    BinaryFile {
        path: String,
    },
    Multipart {
        boundary: String,
        parts: Vec<PreparedMultipartPart>,
    },
}

/// A single multipart part ready for wire assembly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedMultipartPart {
    pub headers: Vec<(String, String)>,
    pub content: PreparedPartContent,
}

/// Content of a prepared multipart part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreparedPartContent {
    Text(String),
    BinaryFile(String),
}

/// Returns `true` when the effective (last) `Content-Type` header media type is
/// `application/x-www-form-urlencoded`.
pub fn is_form_urlencoded_content_type(headers: &[(String, String)]) -> bool {
    crate::response_format::header_content_type(headers).is_some_and(|ct| {
        crate::response_format::media_type(ct)
            .eq_ignore_ascii_case("application/x-www-form-urlencoded")
    })
}

/// Fold a multiline `application/x-www-form-urlencoded` body into a single wire-ready
/// line by trimming each line and concatenating non-empty lines without line breaks.
///
/// Supports leading-`&` (`a=1\n  &b=2`), trailing-`&` (`a=1&\n  b=2`), and blank lines
/// between parameters while preserving spaces inside parameter values.
pub fn fold_form_urlencoded_body(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    for line in body.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            out.push_str(trimmed);
        }
    }
    out
}

/// Extract the `boundary` parameter from a `Content-Type: multipart/...` header.
///
/// Uses the last `Content-Type` header (matching `response_format::header_content_type`),
/// requires a non-empty `multipart/<subtype>` media type, and parses parameters
/// with quote-aware `;` splitting. Returns `None` if no valid boundary is present.
pub fn extract_multipart_boundary(headers: &[(String, String)]) -> Option<String> {
    let value = crate::response_format::header_content_type(headers)?;
    extract_multipart_boundary_from_value(value)
}

/// Extract the `boundary` parameter directly from a `Content-Type` header value string.
pub(crate) fn extract_multipart_boundary_from_value(value: &str) -> Option<String> {
    let (raw_media, params) = match value.split_once(';') {
        Some((media, rest)) => (media, rest),
        None => (value, ""),
    };
    let media_type = raw_media.trim();
    let (ty, subtype) = media_type.split_once('/')?;
    if !ty.eq_ignore_ascii_case("multipart")
        || subtype.is_empty()
        || subtype.chars().any(char::is_whitespace)
    {
        return None;
    }
    for param in split_content_type_params(params) {
        let Some((key, raw_val)) = param.split_once('=') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("boundary") {
            continue;
        }
        let val = raw_val.trim();
        let unquoted = if val.len() >= 2 && val.starts_with('"') && val.ends_with('"') {
            unescape_quoted_param(&val[1..val.len() - 1])
        } else {
            val.to_owned()
        };
        if !unquoted.is_empty() {
            return Some(unquoted);
        }
    }
    None
}

pub(crate) fn split_content_type_params(params: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in params.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_quotes && ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if ch == ';' && !in_quotes {
            out.push(&params[start..idx]);
            start = idx + 1;
        }
    }
    out.push(&params[start..]);
    out
}

fn unescape_quoted_param(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Validate a resolved multipart part header name and value before writing to the wire.
///
/// Rejects CRLF/NUL injection, invalid HTTP header names, and control characters.
pub fn validate_multipart_part_header(name: &str, value: &str) -> Result<()> {
    reqwest::header::HeaderName::from_bytes(name.as_bytes())
        .context("Invalid multipart part header name")?;
    reqwest::header::HeaderValue::from_str(value).context("Invalid multipart part header value")?;
    Ok(())
}

/// Parse a single line as a `< path` or `<@ path` file directive.
///
/// Requires at least one ASCII space or tab after `<` or `<@` so XML/HTML tags like
/// `<html` or `<root>` are never mistaken for file references.
pub fn parse_file_directive(line: &str) -> Option<FileDirective<'_>> {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("<@") {
        if !rest.starts_with([' ', '\t']) {
            return None;
        }
        let path = rest.trim();
        if path.is_empty() {
            return None;
        }
        return Some(FileDirective {
            kind: FileDirectiveKind::Template,
            path,
        });
    }
    if let Some(rest) = trimmed.strip_prefix('<') {
        if !rest.starts_with([' ', '\t']) {
            return None;
        }
        let path = rest.trim();
        if path.is_empty() {
            return None;
        }
        return Some(FileDirective {
            kind: FileDirectiveKind::Binary,
            path,
        });
    }
    None
}

/// Parse a whole request body (or multipart part body) as a single-line `< path` or `<@ path`
/// file directive, ignoring surrounding blank lines.
pub fn parse_whole_body_file_directive(body: &str) -> Option<FileDirective<'_>> {
    let mut non_empty = body.lines().filter(|line| !line.trim().is_empty());
    let first = non_empty.next()?;
    if non_empty.next().is_some() {
        return None;
    }
    parse_file_directive(first)
}

/// Validate that `headers` contain exactly one `Content-Type` header whose multipart boundary
/// matches `boundary`. Shared by request resolution and HTTP send.
pub(crate) fn validate_multipart_content_type(
    headers: &[(String, String)],
    boundary: &str,
) -> Result<()> {
    let mut content_types = headers
        .iter()
        .filter(|(name, _)| name.trim().eq_ignore_ascii_case("content-type"));
    if content_types.next().is_none() {
        bail!(
            "Multipart request is missing its Content-Type header (expected boundary '{boundary}')"
        );
    }
    if content_types.next().is_some() {
        bail!(
            "Multipart request has multiple Content-Type headers; keep a single Content-Type with boundary '{boundary}'"
        );
    }
    match extract_multipart_boundary(headers) {
        Some(actual) if actual == boundary => Ok(()),
        Some(actual) => bail!(
            "Multipart Content-Type boundary '{actual}' does not match prepared body boundary '{boundary}'"
        ),
        None => bail!(
            "Multipart Content-Type header was changed without replacing the request body (expected boundary '{boundary}')"
        ),
    }
}

/// Parse a `.http` multipart body delimited by `--<boundary>` and terminated by `--<boundary>--`.
pub(crate) fn parse_multipart_body(body: &str, boundary: &str) -> Result<Vec<MultipartPart>> {
    if boundary.is_empty() {
        bail!("Multipart boundary cannot be empty");
    }
    let delim = format!("--{boundary}");
    let closing = format!("--{boundary}--");

    let lines: Vec<&str> = body.split_inclusive('\n').collect();
    let mut line_idx = 0;

    // Skip optional preamble before the first `--boundary`.
    while line_idx < lines.len() {
        let stripped = strip_line_ending(lines[line_idx]);
        if stripped == delim {
            break;
        }
        if stripped == closing {
            bail!("Multipart body contains no parts");
        }
        line_idx += 1;
    }

    if line_idx >= lines.len() {
        bail!("Multipart body does not contain boundary '{delim}'");
    }

    // Advance past the opening `--boundary` line.
    line_idx += 1;
    let mut parts = Vec::new();
    let mut closed = false;

    while line_idx < lines.len() {
        // Parse part headers until the first blank line.
        let mut headers = Vec::new();
        let mut found_blank = false;
        while line_idx < lines.len() {
            let stripped = strip_line_ending(lines[line_idx]);
            if stripped == delim || stripped == closing {
                bail!("Multipart part is missing blank line between headers and content");
            }
            if stripped.trim().is_empty() {
                found_blank = true;
                line_idx += 1;
                break;
            }
            let Some((name, value)) = stripped.split_once(':') else {
                bail!("Invalid multipart part header: expected Name: value");
            };
            let name = name.trim();
            if name.is_empty() {
                bail!("Empty multipart part header name");
            }
            headers.push((name.to_owned(), value.trim().to_owned()));
            line_idx += 1;
        }

        if !found_blank {
            bail!("Multipart part is missing blank line between headers and content");
        }

        // Collect part body lines until the next `--boundary` or `--boundary--`.
        let mut raw_content = String::new();
        let mut next_is_closing = false;
        let mut found_next_delim = false;
        while line_idx < lines.len() {
            let stripped = strip_line_ending(lines[line_idx]);
            if stripped == delim {
                found_next_delim = true;
                line_idx += 1;
                break;
            }
            if stripped == closing {
                found_next_delim = true;
                next_is_closing = true;
                line_idx += 1;
                break;
            }
            raw_content.push_str(lines[line_idx]);
            line_idx += 1;
        }

        if !found_next_delim {
            bail!("Multipart body is missing closing boundary '{closing}'");
        }

        // Strip the single line ending immediately preceding the boundary line (per RFC 2046).
        let trimmed_content = strip_line_ending(&raw_content);
        let content = match parse_whole_body_file_directive(trimmed_content) {
            Some(FileDirective {
                kind: FileDirectiveKind::Binary,
                path,
            }) => MultipartPartContent::BinaryFile(path.to_owned()),
            Some(FileDirective {
                kind: FileDirectiveKind::Template,
                path,
            }) => MultipartPartContent::TemplateFile(path.to_owned()),
            None => MultipartPartContent::Text(trimmed_content.to_owned()),
        };

        parts.push(MultipartPart { headers, content });

        if next_is_closing {
            closed = true;
            break;
        }
    }

    if !closed {
        bail!("Multipart body is missing closing boundary '{closing}'");
    }
    if parts.is_empty() {
        bail!("Multipart body contains no parts");
    }
    Ok(parts)
}

/// Read a `<@ path` UTF-8 template file inside the workspace with the 8 MiB text cap.
pub fn read_template_file(
    workspace_root: &Path,
    file_path: &Path,
    reference: &str,
) -> Result<String> {
    fs_safe::read_relative_utf8_bounded(
        workspace_root,
        file_path,
        reference,
        fs_safe::MAX_TEXT_FILE_BYTES,
        TEMPLATE_LIMIT_DESC,
    )
}

/// Assemble the final HTTP wire bytes right before sending, resolving any `< path` file
/// references through `fs_safe` without following symlinks and enforcing [`MAX_REQUEST_BYTES`]
/// (32 MiB).
///
/// Multipart boundaries and part headers are always framed with CRLF (`\r\n`) per RFC 7578,
/// while inline text parts and `<@` template contents preserve their source line endings.
pub(crate) fn materialize_wire_body(
    inline_body: Option<&str>,
    prepared_body: &PreparedRequestBody,
    workspace_root: &Path,
    file_path: &Path,
) -> Result<Option<Vec<u8>>> {
    match prepared_body {
        PreparedRequestBody::Inline => match inline_body {
            Some(text) => {
                if text.len() as u64 > MAX_REQUEST_BYTES {
                    bail!("Request body exceeds the {REQUEST_LIMIT_DESC}");
                }
                Ok(Some(text.as_bytes().to_vec()))
            }
            None => Ok(None),
        },
        PreparedRequestBody::BinaryFile { path } => {
            let bytes = fs_safe::read_relative_bytes_bounded(
                workspace_root,
                file_path,
                path,
                MAX_REQUEST_BYTES,
                REQUEST_LIMIT_DESC,
            )?;
            Ok(Some(bytes))
        }
        PreparedRequestBody::Multipart { boundary, parts } => {
            if boundary.is_empty() || boundary.contains(['\r', '\n', '\0']) {
                bail!("Invalid multipart boundary");
            }
            let mut out = Vec::new();
            for part in parts {
                push_checked(&mut out, b"--")?;
                push_checked(&mut out, boundary.as_bytes())?;
                push_checked(&mut out, b"\r\n")?;
                for (name, value) in &part.headers {
                    validate_multipart_part_header(name, value)?;
                    push_checked(&mut out, name.as_bytes())?;
                    push_checked(&mut out, b": ")?;
                    push_checked(&mut out, value.as_bytes())?;
                    push_checked(&mut out, b"\r\n")?;
                }
                push_checked(&mut out, b"\r\n")?;
                match &part.content {
                    PreparedPartContent::Text(text) => {
                        push_checked(&mut out, text.as_bytes())?;
                    }
                    PreparedPartContent::BinaryFile(path) => {
                        let remaining = MAX_REQUEST_BYTES.saturating_sub(out.len() as u64);
                        let bytes = fs_safe::read_relative_bytes_bounded(
                            workspace_root,
                            file_path,
                            path,
                            remaining,
                            REQUEST_LIMIT_DESC,
                        )?;
                        push_checked(&mut out, &bytes)?;
                    }
                }
                push_checked(&mut out, b"\r\n")?;
            }
            push_checked(&mut out, b"--")?;
            push_checked(&mut out, boundary.as_bytes())?;
            push_checked(&mut out, b"--\r\n")?;
            Ok(Some(out))
        }
    }
}

fn push_checked(out: &mut Vec<u8>, chunk: &[u8]) -> Result<()> {
    if (out.len() as u64).saturating_add(chunk.len() as u64) > MAX_REQUEST_BYTES {
        bail!("Request body exceeds the {REQUEST_LIMIT_DESC}");
    }
    out.extend_from_slice(chunk);
    Ok(())
}

fn strip_line_ending(line: &str) -> &str {
    line.strip_suffix("\r\n")
        .or_else(|| line.strip_suffix('\n'))
        .unwrap_or(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn extracts_multipart_boundary_quoted_and_unquoted() {
        assert_eq!(
            extract_multipart_boundary(&[(
                "Content-Type".into(),
                "multipart/form-data; boundary=WebAppBoundary".into()
            )]),
            Some("WebAppBoundary".into())
        );
        assert_eq!(
            extract_multipart_boundary(&[(
                "content-type".into(),
                "MULTIPART/mixed; charset=utf-8; BOUNDARY=\"quoted-boundary\"".into()
            )]),
            Some("quoted-boundary".into())
        );
        assert_eq!(
            extract_multipart_boundary(&[("Content-Type".into(), "multipart/form-data".into())]),
            None
        );
        assert_eq!(
            extract_multipart_boundary(&[(
                "Content-Type".into(),
                "application/json; boundary=ignored".into()
            )]),
            None
        );
        // Quoted boundary containing ';' and escaped quotes, plus empty subtype rejection and last-wins.
        assert_eq!(
            extract_multipart_boundary(&[(
                "Content-Type".into(),
                "multipart/form-data; boundary=\"a;b\"".into()
            )]),
            Some("a;b".into())
        );
        assert_eq!(
            extract_multipart_boundary(&[(
                "Content-Type".into(),
                "multipart/form-data; boundary=\"a\\\"b\"".into()
            )]),
            Some("a\"b".into())
        );
        assert_eq!(
            extract_multipart_boundary(&[(
                "Content-Type".into(),
                "multipart/; boundary=abc".into()
            )]),
            None
        );
        assert_eq!(
            extract_multipart_boundary(&[
                (
                    "Content-Type".into(),
                    "multipart/form-data; boundary=first".into()
                ),
                (
                    "Content-Type".into(),
                    "multipart/form-data; boundary=last".into()
                ),
            ]),
            Some("last".into())
        );
        assert_eq!(
            extract_multipart_boundary(&[
                (
                    "Content-Type".into(),
                    "multipart/form-data; boundary=first".into()
                ),
                ("Content-Type".into(), "application/json".into()),
            ]),
            None
        );
    }

    #[test]
    fn rejects_crlf_and_invalid_multipart_part_headers_on_materialize() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let bad_val = PreparedRequestBody::Multipart {
            boundary: "B".into(),
            parts: vec![PreparedMultipartPart {
                headers: vec![(
                    "Content-Disposition".into(),
                    "form-data; name=\"x\"; filename=\"a.txt\r\nEvil: 1\"".into(),
                )],
                content: PreparedPartContent::Text("hello".into()),
            }],
        };
        assert!(
            materialize_wire_body(None, &bad_val, root, Path::new("api.http")).is_err(),
            "CRLF in part header value must be rejected"
        );

        let bad_name = PreparedRequestBody::Multipart {
            boundary: "B".into(),
            parts: vec![PreparedMultipartPart {
                headers: vec![("Bad Header".into(), "value".into())],
                content: PreparedPartContent::Text("hello".into()),
            }],
        };
        assert!(
            materialize_wire_body(None, &bad_name, root, Path::new("api.http")).is_err(),
            "invalid part header name must be rejected"
        );
    }

    #[test]
    fn parses_file_directives_without_false_positives_on_markup() {
        assert_eq!(
            parse_file_directive("< ./avatar.png"),
            Some(FileDirective {
                kind: FileDirectiveKind::Binary,
                path: "./avatar.png",
            })
        );
        assert_eq!(
            parse_file_directive("  <@   ../templates/body.json  "),
            Some(FileDirective {
                kind: FileDirectiveKind::Template,
                path: "../templates/body.json",
            })
        );
        // XML/HTML tags or empty paths must never match.
        for non_dir in [
            "<html>",
            "<root/>",
            "<!DOCTYPE html>",
            "<",
            "<@",
            "<   ",
            "<@  ",
        ] {
            assert_eq!(
                parse_file_directive(non_dir),
                None,
                "unexpected match: {non_dir}"
            );
        }
        // Whole-body requires a single non-empty line.
        assert!(parse_whole_body_file_directive("< ./a.bin\n\n").is_some());
        assert!(parse_whole_body_file_directive("< ./a.bin\nextra").is_none());
    }

    #[test]
    fn parses_and_materializes_multipart_with_binary_file_and_crlf() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("api")).unwrap();
        let png_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0xff];
        fs::write(root.join("api/avatar.png"), png_bytes).unwrap();

        let body = "\
--WebAppBoundary
Content-Disposition: form-data; name=\"title\"

My Avatar
--WebAppBoundary
Content-Disposition: form-data; name=\"file\"; filename=\"avatar.png\"
Content-Type: image/png

< ./avatar.png
--WebAppBoundary--
";
        let parts = parse_multipart_body(body, "WebAppBoundary").unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(
            parts[0].content,
            MultipartPartContent::Text("My Avatar".into())
        );
        assert_eq!(
            parts[1].content,
            MultipartPartContent::BinaryFile("./avatar.png".into())
        );

        let prepared = PreparedRequestBody::Multipart {
            boundary: "WebAppBoundary".into(),
            parts: vec![
                PreparedMultipartPart {
                    headers: parts[0].headers.clone(),
                    content: PreparedPartContent::Text("My Avatar".into()),
                },
                PreparedMultipartPart {
                    headers: parts[1].headers.clone(),
                    content: PreparedPartContent::BinaryFile("./avatar.png".into()),
                },
            ],
        };
        let wire = materialize_wire_body(None, &prepared, root, Path::new("api/upload.http"))
            .unwrap()
            .unwrap();

        let mut expected = Vec::new();
        expected.extend_from_slice(
            b"--WebAppBoundary\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nMy Avatar\r\n",
        );
        expected.extend_from_slice(
            b"--WebAppBoundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"avatar.png\"\r\nContent-Type: image/png\r\n\r\n",
        );
        expected.extend_from_slice(png_bytes);
        expected.extend_from_slice(b"\r\n--WebAppBoundary--\r\n");
        assert_eq!(wire, expected);
    }

    #[test]
    fn rejects_malformed_multipart_bodies() {
        assert!(parse_multipart_body("no boundary here", "B").is_err());
        assert!(parse_multipart_body("--B--\n", "B").is_err());
        assert!(parse_multipart_body("--B\nContent-Disposition: x\n--B--\n", "B").is_err());
        assert!(parse_multipart_body("--B\nContent-Disposition: x\n\nhello\n", "B").is_err());
        assert!(parse_multipart_body("--B\nnot a header\n\nhello\n--B--\n", "B").is_err());
    }

    fn capture_raw_body_server() -> (String, std::thread::JoinHandle<Vec<u8>>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/upload", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if let Some(val) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = val.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0u8; length];
            reader.read_exact(&mut body).unwrap();
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            body
        });
        (url, handle)
    }

    #[test]
    fn end_to_end_binary_template_multipart_and_no_directive_injection() {
        use crate::workspace::Workspace;
        use std::sync::{Arc, atomic::AtomicBool};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("api")).unwrap();
        fs::create_dir_all(root.join("fixtures")).unwrap();
        let raw_bin: &[u8] = b"\x00\xff{{not_expanded}}\x89PNG";
        fs::write(root.join("fixtures/data.bin"), raw_bin).unwrap();
        fs::write(root.join("fixtures/tpl.json"), r#"{"user":"{{who}}"}"#).unwrap();

        // 1. Raw binary file with variable in path (and unexpanded `{{...}}` inside binary).
        let (url, server) = capture_raw_body_server();
        fs::write(
            root.join("api/test.http"),
            format!(
                "@file = data.bin\n@who = Ada\n@inject = < ../fixtures/data.bin\n\
                 ### Binary\nPOST {url}\nContent-Type: application/octet-stream\n\n< ../fixtures/{{{{file}}}}\n\
                 ### Template\nPOST {url}\nContent-Type: application/json\n\n<@ ../fixtures/tpl.json\n\
                 ### NoInject\nPOST {url}\nContent-Type: text/plain\n\n{{{{inject}}}}\n"
            ),
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(root).unwrap();
        ws.select(Path::new("api/test.http")).unwrap();

        let prepared = ws.prepare_request_by_index_with_scripts(0, true).unwrap();
        assert_eq!(prepared.request.body, None);
        let outcome = crate::script::spawn(prepared, Arc::new(AtomicBool::new(false)), || {})
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(outcome.response.unwrap().status, 200);
        assert_eq!(server.join().unwrap(), raw_bin);

        // 2. Template file `<@` expands `{{who}}` into Request.body.
        let (url2, server2) = capture_raw_body_server();
        let mut prepared2 = ws.prepare_request_by_index_with_scripts(1, true).unwrap();
        prepared2.request.url = url2;
        assert_eq!(prepared2.request.body.as_deref(), Some(r#"{"user":"Ada"}"#));
        let outcome2 = crate::script::spawn(prepared2, Arc::new(AtomicBool::new(false)), || {})
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(outcome2.response.unwrap().status, 200);
        assert_eq!(server2.join().unwrap(), br#"{"user":"Ada"}"#);

        // 3. Variable holding `< ../fixtures/data.bin` is sent literally, never read as a file.
        let (url3, server3) = capture_raw_body_server();
        let mut prepared3 = ws.prepare_request_by_index_with_scripts(2, true).unwrap();
        prepared3.request.url = url3;
        assert_eq!(prepared3.prepared_body, PreparedRequestBody::Inline);
        let outcome3 = crate::script::spawn(prepared3, Arc::new(AtomicBool::new(false)), || {})
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(outcome3.response.unwrap().status, 200);
        assert_eq!(server3.join().unwrap(), b"< ../fixtures/data.bin");

        // 4. Multipart with inline text, `<@` template, and `<` binary file.
        let (url4, server4) = capture_raw_body_server();
        fs::write(
            root.join("api/multi.http"),
            format!(
                "@who = Ada\n### Upload\nPOST {url4}\n\
                 Content-Type: multipart/form-data; boundary=B1\n\n\
                 --B1\n\
                 Content-Disposition: form-data; name=\"meta\"\n\
                 Content-Type: application/json\n\n\
                 <@ ../fixtures/tpl.json\n\
                 --B1\n\
                 Content-Disposition: form-data; name=\"bin\"; filename=\"data.bin\"\n\
                 Content-Type: application/octet-stream\n\n\
                 < ../fixtures/data.bin\n\
                 --B1--\n"
            ),
        )
        .unwrap();
        ws.select(Path::new("api/multi.http")).unwrap();
        let prepared4 = ws.prepare_request_by_index_with_scripts(0, true).unwrap();
        assert_eq!(prepared4.request.body, None);
        let outcome4 = crate::script::spawn(prepared4, Arc::new(AtomicBool::new(false)), || {})
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(outcome4.response.unwrap().status, 200);
        let sent = server4.join().unwrap();
        assert!(sent.starts_with(b"--B1\r\nContent-Disposition: form-data; name=\"meta\"\r\nContent-Type: application/json\r\n\r\n{\"user\":\"Ada\"}\r\n--B1\r\n"));
        assert!(sent.windows(raw_bin.len()).any(|w| w == raw_bin));
        assert!(sent.ends_with(b"\r\n--B1--\r\n"));

        // 5. Multipart `<@` template path with variable interpolation.
        let (url5, server5) = capture_raw_body_server();
        fs::write(
            root.join("api/multi_tpl_var.http"),
            format!(
                "@who = Grace\n@tpl = tpl.json\n### Upload Tpl Var\nPOST {url5}\n\
                 Content-Type: multipart/form-data; boundary=B2\n\n\
                 --B2\n\
                 Content-Disposition: form-data; name=\"meta\"\n\
                 Content-Type: application/json\n\n\
                 <@ ../fixtures/{{{{tpl}}}}\n\
                 --B2--\n"
            ),
        )
        .unwrap();
        ws.select(Path::new("api/multi_tpl_var.http")).unwrap();
        let prepared5 = ws.prepare_request_by_index_with_scripts(0, true).unwrap();
        let outcome5 = crate::script::spawn(prepared5, Arc::new(AtomicBool::new(false)), || {})
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(outcome5.response.unwrap().status, 200);
        assert_eq!(
            server5.join().unwrap(),
            b"--B2\r\nContent-Disposition: form-data; name=\"meta\"\r\nContent-Type: application/json\r\n\r\n{\"user\":\"Grace\"}\r\n--B2--\r\n"
        );
    }

    #[test]
    fn folds_multiline_form_urlencoded_bodies_and_sends_without_trailing_newlines() {
        use crate::workspace::Workspace;
        use std::sync::{Arc, atomic::AtomicBool};

        assert!(is_form_urlencoded_content_type(&[(
            "Content-Type".into(),
            "APPLICATION/X-WWW-FORM-URLENCODED; charset=utf-8".into()
        )]));
        assert!(!is_form_urlencoded_content_type(&[(
            "Content-Type".into(),
            "application/json".into()
        )]));
        assert!(is_form_urlencoded_content_type(&[
            ("Content-Type".into(), "application/json".into()),
            (
                "content-type".into(),
                "application/x-www-form-urlencoded".into()
            ),
        ]));
        assert!(!is_form_urlencoded_content_type(&[
            (
                "Content-Type".into(),
                "application/x-www-form-urlencoded".into()
            ),
            ("Content-Type".into(), "text/plain".into()),
        ]));

        assert_eq!(
            fold_form_urlencoded_body(
                "grant_type=client_credentials\n  &client_id={{id}}\n\n  &audience=https://api.test/v1\n"
            ),
            "grant_type=client_credentials&client_id={{id}}&audience=https://api.test/v1"
        );
        assert_eq!(
            fold_form_urlencoded_body("a=1&\r\n  b=hello world&\r\n  c=3"),
            "a=1&b=hello world&c=3"
        );

        // End-to-end: two blank-line-separated form requests + multiline form folding.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (url1, server1) = capture_raw_body_server();
        let (url2, server2) = capture_raw_body_server();
        fs::write(
            root.join("oauth.http"),
            format!(
                "@aud = https://api.example.com/\n\
                 ### First\n\
                 POST {url1}\n\
                 Content-Type: application/x-www-form-urlencoded\n\n\
                 grant_type=client_credentials&audience={{{{aud}}}}\n\n\
                 ### Second\n\
                 POST {url2}\n\
                 Content-Type: application/x-www-form-urlencoded\n\n\
                 grant_type=client_credentials\n  &audience={{{{aud}}}}\n\n"
            ),
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(root).unwrap();
        ws.select(Path::new("oauth.http")).unwrap();

        let p1 = ws.prepare_request_by_index_with_scripts(0, true).unwrap();
        let o1 = crate::script::spawn(p1, Arc::new(AtomicBool::new(false)), || {})
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(o1.response.unwrap().status, 200);
        assert_eq!(
            server1.join().unwrap(),
            b"grant_type=client_credentials&audience=https://api.example.com/"
        );

        let p2 = ws.prepare_request_by_index_with_scripts(1, true).unwrap();
        let o2 = crate::script::spawn(p2, Arc::new(AtomicBool::new(false)), || {})
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(o2.response.unwrap().status, 200);
        assert_eq!(
            server2.join().unwrap(),
            b"grant_type=client_credentials&audience=https://api.example.com/"
        );
    }

    #[test]
    fn enforces_32_mib_limit_on_multipart_text_and_binary_parts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("api")).unwrap();
        fs::write(root.join("api/tiny.bin"), b"0123456789abcdef").unwrap();

        // 1. Multipart text parts whose combined size + framing exceeds MAX_REQUEST_BYTES.
        let big_text = "x".repeat(MAX_REQUEST_BYTES as usize);
        let over_text = PreparedRequestBody::Multipart {
            boundary: "B".into(),
            parts: vec![PreparedMultipartPart {
                headers: vec![("Content-Disposition".into(), "form-data; name=\"a\"".into())],
                content: PreparedPartContent::Text(big_text),
            }],
        };
        let err = materialize_wire_body(None, &over_text, root, Path::new("api/upload.http"))
            .unwrap_err();
        assert!(format!("{err:#}").contains(REQUEST_LIMIT_DESC), "{err:#}");

        // 2. Binary file part that pushes the assembled multipart body past MAX_REQUEST_BYTES.
        let near_cap = "x".repeat((MAX_REQUEST_BYTES - 128) as usize);
        let over_bin = PreparedRequestBody::Multipart {
            boundary: "B".into(),
            parts: vec![
                PreparedMultipartPart {
                    headers: vec![("Content-Disposition".into(), "form-data; name=\"a\"".into())],
                    content: PreparedPartContent::Text(near_cap),
                },
                PreparedMultipartPart {
                    headers: vec![(
                        "Content-Disposition".into(),
                        "form-data; name=\"f\"; filename=\"tiny.bin\"".into(),
                    )],
                    content: PreparedPartContent::BinaryFile("./tiny.bin".into()),
                },
            ],
        };
        let err =
            materialize_wire_body(None, &over_bin, root, Path::new("api/upload.http")).unwrap_err();
        assert!(format!("{err:#}").contains(REQUEST_LIMIT_DESC), "{err:#}");
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(64))]

            #[test]
            fn fold_form_urlencoded_body_removes_newlines_and_is_idempotent(
                lines in prop::collection::vec(
                    ("[a-zA-Z0-9 _=&.:/%\u{00e9}\u{1f680}]{0,16}", prop_oneof![Just("\n"), Just("\r\n")]),
                    0..8,
                ),
                tail in "[a-zA-Z0-9 _=&.:/%\u{00e9}\u{1f680}]{0,16}",
            ) {
                let mut input = String::new();
                for (line, eol) in &lines {
                    input.push_str(line);
                    input.push_str(eol);
                }
                input.push_str(&tail);

                let folded = fold_form_urlencoded_body(&input);
                prop_assert!(!folded.contains('\n'));
                prop_assert!(!folded.contains('\r'));
                prop_assert_eq!(fold_form_urlencoded_body(&folded), folded.clone());

                let expected: String = input
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .collect();
                prop_assert_eq!(folded, expected);
            }
        }
    }
}
