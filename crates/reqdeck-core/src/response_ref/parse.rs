use super::{CachedResponse, MAX_EXTRACTED_BYTES, is_cross_file_hash_prefix, is_valid_request_id};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JsonSegment {
    Key(String),
    Index(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResponseSelector {
    Status,
    BodyRaw,
    BodyJson(Vec<JsonSegment>),
    Header(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResponseRef {
    pub file: Option<PathBuf>,
    pub request_id: String,
    pub selector: ResponseSelector,
}

impl ResponseRef {
    /// Format a `{{<request_id>.response.body...}}` placeholder for a JSON path (`$` for the
    /// whole body, or a JSONPath expression like `$.user.id`).
    pub fn format_body_placeholder(request_id: &str, json_path: &str) -> String {
        if json_path == "$" {
            format!("{{{{{request_id}.response.body}}}}")
        } else {
            format!("{{{{{request_id}.response.body.{json_path}}}}}")
        }
    }

    /// Parse a placeholder body (trimmed text between `{{` and `}}`) as a response
    /// reference.
    ///
    /// Returns:
    /// - `Ok(None)` when `expr` is not a response reference (no `.response.` marker).
    /// - `Ok(Some(ref))` when `expr` is a valid response reference.
    /// - `Err(_)` when `expr` attempts a response reference with invalid syntax.
    pub fn parse(expr: &str) -> Result<Option<Self>> {
        // Split a cross-file `<path>#<id>.response.<selector>` prefix before looking for
        // `.response.`, so filenames containing `.response.` (e.g. `api.response.http#req...`)
        // still parse while `#` inside JSON bracket keys (e.g. `req.response.body["a#b"]`) is
        // left untouched.
        if let Some((before_hash, after_hash)) = expr.split_once('#')
            && is_cross_file_hash_prefix(before_hash)
            && (after_hash.contains(".response.") || after_hash.ends_with(".response"))
        {
            let Some((id_str, selector_str)) = after_hash.split_once(".response.") else {
                bail!(
                    "Incomplete response reference: expected .response.body, .response.headers.<name>, or .response.status"
                );
            };
            let file = parse_workspace_http_path(before_hash)?;
            if !is_valid_request_id(id_str) {
                bail!("Invalid request name in response reference: {id_str}");
            }
            let selector = parse_selector(selector_str)?;
            return Ok(Some(Self {
                file: Some(file),
                request_id: id_str.to_owned(),
                selector,
            }));
        }

        let Some((target, selector_str)) = expr.split_once(".response.") else {
            if expr.ends_with(".response") {
                bail!(
                    "Incomplete response reference: expected .response.body, .response.headers.<name>, or .response.status"
                );
            }
            return Ok(None);
        };

        if !is_valid_request_id(target) {
            bail!("Invalid request name in response reference: {target}");
        }

        let selector = parse_selector(selector_str)?;
        Ok(Some(Self {
            file: None,
            request_id: target.to_owned(),
            selector,
        }))
    }

    pub fn target_file<'a>(&'a self, current_file: &'a Path) -> &'a Path {
        self.file.as_deref().unwrap_or(current_file)
    }

    pub fn display_target(&self, current_file: &Path) -> String {
        let file = self.target_file(current_file);
        format!(
            "'{}' in {}",
            self.request_id,
            crate::fs_safe::format_posix_path(file)
        )
    }

    pub(crate) fn extract_with_json_cache(
        &self,
        response: &CachedResponse,
        target_file: &Path,
        json_cache: &mut HashMap<(PathBuf, String), Value>,
    ) -> Result<String> {
        self.extract_inner(response, |resp| {
            let key = (target_file.to_path_buf(), self.request_id.clone());
            if !json_cache.contains_key(&key) {
                let root = self.parse_structured_body(resp)?;
                json_cache.insert(key.clone(), root);
            }
            Ok(&json_cache[&key])
        })
    }

    fn parse_structured_body(&self, resp: &CachedResponse) -> Result<Value> {
        parse_cached_structured_body(resp, &self.request_id)
    }
}

pub(crate) fn parse_cached_structured_body(
    resp: &CachedResponse,
    request_id: &str,
) -> Result<Value> {
    if crate::response_format::header_format(&resp.headers)
        == Some(crate::response_format::ResponseFormat::Yaml)
    {
        return crate::yaml::parse_yaml_to_json(&resp.body).with_context(|| {
            format!(
                "Response body for '{}' (HTTP {}) is not valid YAML",
                request_id, resp.status
            )
        });
    }
    serde_json::from_slice(crate::strip_utf8_bom_bytes(&resp.body)).with_context(|| {
        format!(
            "Response body for '{}' (HTTP {}) is not valid JSON",
            request_id, resp.status
        )
    })
}

impl ResponseRef {
    fn extract_inner<'a, F>(&self, response: &'a CachedResponse, parse_json: F) -> Result<String>
    where
        F: FnOnce(&'a CachedResponse) -> Result<&'a Value>,
    {
        let value = match &self.selector {
            ResponseSelector::Status => response.status.to_string(),
            ResponseSelector::BodyRaw => {
                let text = std::str::from_utf8(&response.body).with_context(|| {
                    format!(
                        "Response body for '{}' (HTTP {}) is not UTF-8 text",
                        self.request_id, response.status
                    )
                })?;
                text.to_owned()
            }
            ResponseSelector::Header(name) => response
                .headers
                .iter()
                .find(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.clone())
                .with_context(|| {
                    format!(
                        "Response header '{name}' not found on '{}' (HTTP {})",
                        self.request_id, response.status
                    )
                })?,
            ResponseSelector::BodyJson(segments) => {
                let root = parse_json(response)?;
                let mut current = root;
                for segment in segments {
                    match segment {
                        JsonSegment::Key(key) => {
                            let Some(object) = current.as_object() else {
                                bail!(
                                    "Cannot access JSON field '{key}' on non-object value in '{}' (HTTP {})",
                                    self.request_id,
                                    response.status
                                );
                            };
                            let Some(next) = object.get(key) else {
                                bail!(
                                    "JSON field '{key}' not found on '{}' (HTTP {})",
                                    self.request_id,
                                    response.status
                                );
                            };
                            current = next;
                        }
                        JsonSegment::Index(index) => {
                            let Some(array) = current.as_array() else {
                                bail!(
                                    "Cannot index [{index}] on non-array value in '{}' (HTTP {})",
                                    self.request_id,
                                    response.status
                                );
                            };
                            let Some(next) = array.get(*index) else {
                                bail!(
                                    "JSON array index [{index}] out of bounds on '{}' (HTTP {})",
                                    self.request_id,
                                    response.status
                                );
                            };
                            current = next;
                        }
                    }
                }
                match current {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    Value::Null => {
                        bail!(
                            "JSON selector resolved to null on '{}' (HTTP {})",
                            self.request_id,
                            response.status
                        );
                    }
                    Value::Array(_) | Value::Object(_) => serde_json::to_string(current)
                        .context("Could not serialize extracted JSON value")?,
                }
            }
        };

        if value.contains('\0') {
            bail!(
                "Extracted value from '{}' cannot contain NUL bytes",
                self.request_id
            );
        }
        if value.len() > MAX_EXTRACTED_BYTES {
            bail!(
                "Extracted value from '{}' exceeds the 8 MiB limit",
                self.request_id
            );
        }
        Ok(value)
    }
}

fn parse_workspace_http_path(raw: &str) -> Result<PathBuf> {
    if raw.is_empty() || raw.starts_with('/') || raw.contains('\\') {
        bail!("Response reference file path must be a workspace-relative .http path: {raw}");
    }
    let Some(path) = crate::fs_safe::decode_posix_relative(raw) else {
        bail!("Invalid workspace-relative path in response reference: {raw}");
    };
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("http"))
    {
        bail!("Response reference file must be a .http file: {raw}");
    }
    Ok(path)
}

fn parse_selector(selector: &str) -> Result<ResponseSelector> {
    if selector == "status" {
        return Ok(ResponseSelector::Status);
    }
    if selector == "body" {
        return Ok(ResponseSelector::BodyRaw);
    }
    if let Some(header) = selector.strip_prefix("headers.") {
        if header.is_empty()
            || !header
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            bail!("Invalid response header name: {header}");
        }
        return Ok(ResponseSelector::Header(header.to_owned()));
    }
    if let Some(rest) = selector.strip_prefix("body.") {
        if rest == "$" {
            return Ok(ResponseSelector::BodyJson(Vec::new()));
        }
        let rest = if let Some(after_dollar) = rest.strip_prefix('$') {
            if let Some(after_dot) = after_dollar.strip_prefix('.') {
                after_dot
            } else if after_dollar.starts_with('[') {
                after_dollar
            } else {
                // Treat keys starting with `$` (such as `$id` or `$schema`) as bare object keys.
                rest
            }
        } else {
            rest
        };
        let segments = parse_json_path(rest)?;
        return Ok(ResponseSelector::BodyJson(segments));
    }
    if selector.starts_with("body[") {
        let segments = parse_json_path(&selector["body".len()..])?;
        return Ok(ResponseSelector::BodyJson(segments));
    }
    bail!("Invalid response selector: {selector}");
}

fn parse_json_path(path: &str) -> Result<Vec<JsonSegment>> {
    if path.is_empty() {
        bail!("Empty JSON path in response selector");
    }
    let mut segments = Vec::new();
    let bytes = path.as_bytes();
    let mut pos = 0;

    while pos < bytes.len() {
        match bytes[pos] {
            b'.' => {
                if segments.is_empty() {
                    bail!("Unexpected leading '.' in JSON path: {path}");
                }
                pos += 1;
                if pos >= bytes.len() {
                    bail!("Trailing '.' in JSON path: {path}");
                }
                if bytes[pos] == b'[' {
                    bail!("Unexpected '[' after '.' in JSON path: {path}");
                }
                let (key, next) = read_bare_key(path, pos)?;
                segments.push(JsonSegment::Key(key));
                pos = next;
            }
            b'[' => {
                let (segment, next) = read_bracket_segment(path, pos)?;
                segments.push(segment);
                pos = next;
            }
            _ if segments.is_empty() => {
                let (key, next) = read_bare_key(path, pos)?;
                segments.push(JsonSegment::Key(key));
                pos = next;
            }
            _ => {
                bail!("Expected '.' or '[' in JSON path: {path}");
            }
        }
    }

    if segments.is_empty() {
        bail!("Empty JSON path in response selector");
    }
    Ok(segments)
}

fn read_bare_key(path: &str, start: usize) -> Result<(String, usize)> {
    let mut end = start;
    let bytes = path.as_bytes();
    while end < bytes.len() && !matches!(bytes[end], b'.' | b'[') {
        if matches!(bytes[end], b']' | b'"' | b'\'') || bytes[end].is_ascii_whitespace() {
            bail!("Invalid character in JSON path: {path}");
        }
        end += 1;
    }
    if end == start {
        bail!("Empty field name in JSON path: {path}");
    }
    Ok((path[start..end].to_owned(), end))
}

fn read_bracket_segment(path: &str, start: usize) -> Result<(JsonSegment, usize)> {
    debug_assert_eq!(path.as_bytes()[start], b'[');
    let rest = &path[start + 1..];
    let Some(first) = rest.as_bytes().first().copied() else {
        bail!("Unclosed '[' in JSON path: {path}");
    };
    if first == b'"' || first == b'\'' {
        let quote = first;
        let mut key = String::new();
        let mut chars = rest[1..].char_indices();
        let mut closed_at = None;
        while let Some((idx, ch)) = chars.next() {
            if ch == '\\' {
                let Some((_, escaped)) = chars.next() else {
                    bail!("Incomplete escape in JSON path: {path}");
                };
                match escaped {
                    '\\' => key.push('\\'),
                    '"' => key.push('"'),
                    '\'' => key.push('\''),
                    'n' => key.push('\n'),
                    'r' => key.push('\r'),
                    't' => key.push('\t'),
                    _ => bail!("Unsupported escape in JSON path: {path}"),
                }
            } else if ch as u32 == quote as u32 {
                closed_at = Some(1 + idx + 1);
                break;
            } else {
                key.push(ch);
            }
        }
        let Some(after_quote) = closed_at else {
            bail!("Unclosed quoted key in JSON path: {path}");
        };
        if rest.as_bytes().get(after_quote) != Some(&b']') {
            bail!("Expected ']' after quoted key in JSON path: {path}");
        }
        Ok((JsonSegment::Key(key), start + 1 + after_quote + 1))
    } else {
        let Some(close) = rest.find(']') else {
            bail!("Unclosed '[' in JSON path: {path}");
        };
        let index_str = &rest[..close];
        if index_str.is_empty() || !index_str.bytes().all(|b| b.is_ascii_digit()) {
            bail!("Invalid array index '[{index_str}]' in JSON path: {path}");
        }
        let index: usize = index_str
            .parse()
            .with_context(|| format!("Array index out of range in JSON path: {path}"))?;
        Ok((JsonSegment::Index(index), start + 1 + close + 1))
    }
}
