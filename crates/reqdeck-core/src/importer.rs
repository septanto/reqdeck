//! Shared internal utilities for OpenAPI, Postman, and cURL importers.

use crate::body::MultipartPartContent;
use anyhow::{Result, bail};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC};
use std::{collections::HashSet, path::Path};

/// RFC 3986 unreserved characters left unencoded in URL query / percent-encoded values.
pub(crate) const RFC3986_UNRESERVED_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Bytes left unencoded by `application/x-www-form-urlencoded` (space is then replaced with `+`).
pub(crate) const FORM_SPACE_PLUS_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~')
    .remove(b' ');

/// Form-urlencoded characters left unencoded by Postman form bodies.
pub(crate) const POSTMAN_FORM_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'*');

/// Shared `.env` guidance footer appended to importer-generated environment files.
pub(crate) const ENV_SECRET_GUIDANCE_FOOTER: &str = "\n# Supply secrets via explicit {{$env.VAR}} placeholders (e.g. token={{$env.API_TOKEN}}) or a gitignored env/*.env file.\n";

pub(crate) fn validate_target_paths(
    target_folder: &Path,
    generate_env: bool,
    env_path: &Path,
) -> Result<()> {
    if target_folder.as_os_str().is_empty() {
        bail!("Enter a target folder path");
    }
    if generate_env && env_path.as_os_str().is_empty() {
        bail!("Enter an environment file path");
    }
    Ok(())
}

/// Portable lowercase ASCII slug safe on Linux and Windows.
pub fn slugify(input: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in input.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || lower == '_' {
            out.push(lower);
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches(['-', '.']).to_owned();
    let mut slug = if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed
    };
    if crate::fs_safe::is_windows_device_name(&slug) {
        slug.push_str("-api");
    }
    slug
}

/// Deduplicate a slug case-insensitively (safe for case-insensitive Windows/macOS filesystems).
pub(crate) fn deduplicate_slug(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_ascii_lowercase()) {
        return base.to_owned();
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base}-{n}");
        if used.insert(candidate.to_ascii_lowercase()) {
            return candidate;
        }
        n += 1;
    }
}

/// Sanitize a parameter name into a valid ReqDeck variable name (`env::is_valid_name`).
pub fn sanitize_var_name(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_alphanumeric() || matches!(ch, '_' | '.' | '-') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        return "param".into();
    }
    if !out
        .chars()
        .next()
        .is_some_and(|ch| ch.is_alphabetic() || ch == '_')
    {
        out.insert(0, '_');
    }
    out
}

pub(crate) fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Truncate `input` so the output is at most `max_chars` Unicode scalar values (inclusive of `…`).
pub(crate) fn truncate_chars(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_owned();
    }
    if max_chars == 0 {
        return String::new();
    }
    let mut out: String = input.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Escape any line whose leading non-whitespace characters start with `###` so imported bodies
/// never accidentally split a `.http` request block. Returns `(sanitized, had_separator)`.
pub(crate) fn escape_http_separators(raw_text: &str) -> (String, bool) {
    let mut had_separator = false;
    let sanitized: Vec<String> = raw_text
        .split('\n')
        .map(|line| {
            if line.trim_start().starts_with("###") {
                had_separator = true;
                line.replacen("###", "## #", 1)
            } else {
                line.to_owned()
            }
        })
        .collect();
    (sanitized.join("\n"), had_separator)
}

/// Sanitize a `Content-Disposition` quoted parameter (`name` / `filename`): collapses control/CR/LF
/// whitespace to single spaces and escapes backslashes and double quotes.
pub(crate) fn escape_disposition_param(raw: &str) -> String {
    collapse_whitespace(raw)
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

/// A single multipart part ready for `.http` serialization by OpenAPI, Postman, or cURL importers.
pub(crate) struct RenderedMultipartPart {
    pub name: String,
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub content: MultipartPartContent,
}

/// Render `parts` into a `.http` `multipart/form-data` body, choosing a collision-free
/// `ReqDeckBoundary` when `explicit_boundary` is `None`. Returns `(boundary, body)`.
pub(crate) fn render_multipart_parts(
    explicit_boundary: Option<&str>,
    parts: &[RenderedMultipartPart],
) -> (String, String) {
    let mut rendered_parts: Vec<String> = Vec::with_capacity(parts.len());
    for part in parts {
        let mut out = String::new();
        let escaped_name = escape_disposition_param(&part.name);
        if let Some(filename) = &part.filename {
            let escaped_fn = escape_disposition_param(filename);
            out.push_str(&format!(
                "Content-Disposition: form-data; name=\"{escaped_name}\"; filename=\"{escaped_fn}\"\n"
            ));
        } else {
            out.push_str(&format!(
                "Content-Disposition: form-data; name=\"{escaped_name}\"\n"
            ));
        }
        if let Some(ct) = &part.content_type {
            let clean_ct = collapse_whitespace(ct);
            if !clean_ct.is_empty() {
                out.push_str(&format!("Content-Type: {clean_ct}\n"));
            }
        }
        out.push('\n');
        match &part.content {
            MultipartPartContent::Text(text) => out.push_str(text),
            MultipartPartContent::BinaryFile(path) => {
                out.push_str("< ");
                out.push_str(path);
            }
            MultipartPartContent::TemplateFile(path) => {
                out.push_str("<@ ");
                out.push_str(path);
            }
        }
        out.push('\n');
        rendered_parts.push(out);
    }

    let boundary = match explicit_boundary {
        Some(b) => b.to_owned(),
        None => {
            let mut candidate = String::from("ReqDeckBoundary");
            let mut suffix = 1usize;
            while rendered_parts.iter().any(|part| part.contains(&candidate)) {
                candidate = format!("ReqDeckBoundary{suffix}");
                suffix += 1;
            }
            candidate
        }
    };

    let mut body = String::new();
    for part in &rendered_parts {
        body.push_str("--");
        body.push_str(&boundary);
        body.push('\n');
        body.push_str(part);
    }
    body.push_str("--");
    body.push_str(&boundary);
    body.push_str("--");
    (boundary, body)
}
