use crate::{fs_safe::PathMutation, http::HttpResponse};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
};

pub const MAX_CACHE_ENTRIES: usize = 32;
pub const MAX_CACHE_TOTAL_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_EXTRACTED_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl CachedResponse {
    pub fn from_http(response: &HttpResponse) -> Self {
        Self {
            status: response.status,
            headers: response.headers.clone(),
            body: response.body.clone(),
        }
    }
}

/// Bounded in-memory cache of the latest HTTP response per `(file, @name)` request.
/// Never persisted to disk.
#[derive(Clone, Debug, Default)]
pub struct ResponseCache {
    entries: BTreeMap<PathBuf, BTreeMap<String, Arc<CachedResponse>>>,
    count: usize,
    order: VecDeque<(PathBuf, String)>,
    total_bytes: usize,
    revision: u64,
    keys_snapshot: Arc<BTreeSet<(PathBuf, String)>>,
}

impl ResponseCache {
    fn sync_snapshot(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        let mut keys = BTreeSet::new();
        for (path, by_id) in &self.entries {
            for id in by_id.keys() {
                keys.insert((path.clone(), id.clone()));
            }
        }
        self.keys_snapshot = Arc::new(keys);
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn keys_arc(&self) -> Arc<BTreeSet<(PathBuf, String)>> {
        Arc::clone(&self.keys_snapshot)
    }

    fn remove_entry(&mut self, file: &Path, request_id: &str) -> Option<Arc<CachedResponse>> {
        let by_id = self.entries.get_mut(file)?;
        let removed = by_id.remove(request_id)?;
        if by_id.is_empty() {
            self.entries.remove(file);
        }
        self.count = self.count.saturating_sub(1);
        self.total_bytes = self.total_bytes.saturating_sub(removed.body.len());
        Some(removed)
    }

    pub fn insert(&mut self, file: PathBuf, request_id: String, response: CachedResponse) {
        self.insert_arc(file, request_id, Arc::new(response));
    }

    fn insert_arc(&mut self, file: PathBuf, request_id: String, response: Arc<CachedResponse>) {
        let body_len = response.body.len();
        let removed_old = if self.remove_entry(&file, &request_id).is_some() {
            self.order.retain(|(existing_file, existing_id)| {
                !(existing_file == &file && existing_id == &request_id)
            });
            true
        } else {
            false
        };
        if body_len > MAX_CACHE_TOTAL_BYTES {
            if removed_old {
                self.sync_snapshot();
            }
            return;
        }
        while self.count >= MAX_CACHE_ENTRIES
            || self.total_bytes.saturating_add(body_len) > MAX_CACHE_TOTAL_BYTES
        {
            let Some((oldest_file, oldest_id)) = self.order.pop_front() else {
                break;
            };
            self.remove_entry(&oldest_file, &oldest_id);
        }
        self.total_bytes = self.total_bytes.saturating_add(body_len);
        self.count += 1;
        self.order.push_back((file.clone(), request_id.clone()));
        self.entries
            .entry(file)
            .or_default()
            .insert(request_id, response);
        self.sync_snapshot();
    }

    pub fn get(&self, file: &Path, request_id: &str) -> Option<&CachedResponse> {
        self.entries.get(file)?.get(request_id).map(Arc::as_ref)
    }

    pub fn contains(&self, file: &Path, request_id: &str) -> bool {
        self.get(file, request_id).is_some()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Path, &str, &CachedResponse)> {
        self.entries.iter().flat_map(|(path, by_id)| {
            by_id
                .iter()
                .map(move |(id, response)| (path.as_path(), id.as_str(), response.as_ref()))
        })
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn remove(&mut self, file: &Path, request_id: &str) -> bool {
        if self.remove_entry(file, request_id).is_some() {
            self.order.retain(|(existing_file, existing_id)| {
                !(existing_file == file && existing_id == request_id)
            });
            self.sync_snapshot();
            true
        } else {
            false
        }
    }

    /// Move the response of `old` to `new`, replacing any response `new` already has.
    pub fn rename_id(&mut self, file: &Path, old: &str, new: &str) {
        if old == new {
            return;
        }
        let Some(response) = self.remove_entry(file, old) else {
            return;
        };
        self.order
            .retain(|(existing_file, existing_id)| !(existing_file == file && existing_id == old));
        self.insert_arc(file.to_path_buf(), new.to_owned(), response);
    }

    pub fn clear(&mut self) {
        if self.count > 0 {
            self.entries.clear();
            self.count = 0;
            self.order.clear();
            self.total_bytes = 0;
            self.sync_snapshot();
        }
    }

    pub fn apply_path_mutation(&mut self, mutation: PathMutation<'_>) {
        if mutation.is_noop() {
            return;
        }
        let matching_files: Vec<PathBuf> = self
            .entries
            .keys()
            .filter(|path| mutation.affects(path))
            .cloned()
            .collect();
        if matching_files.is_empty() {
            return;
        }
        match mutation {
            PathMutation::FileDeleted(_) | PathMutation::DirDeleted(_) => {
                for file in matching_files {
                    if let Some(by_id) = self.entries.remove(&file) {
                        for (_, removed) in by_id {
                            self.count = self.count.saturating_sub(1);
                            self.total_bytes = self.total_bytes.saturating_sub(removed.body.len());
                        }
                    }
                }
                self.order
                    .retain(|(path, _)| !mutation.matches_deleted(path));
            }
            PathMutation::FileRenamed { .. } | PathMutation::DirRenamed { .. } => {
                let mut displaced_keys = BTreeSet::new();
                for old_file in matching_files {
                    let Some(new_file) = mutation.rewrite(&old_file) else {
                        continue;
                    };
                    let Some(by_id) = self.entries.remove(&old_file) else {
                        continue;
                    };
                    let target = self.entries.entry(new_file.clone()).or_default();
                    for (id, value) in by_id {
                        if let Some(displaced) = target.insert(id.clone(), value) {
                            self.count = self.count.saturating_sub(1);
                            self.total_bytes =
                                self.total_bytes.saturating_sub(displaced.body.len());
                            displaced_keys.insert((new_file.clone(), id));
                        }
                    }
                }
                if !displaced_keys.is_empty() {
                    self.order.retain(|item| !displaced_keys.contains(item));
                }
                for (path, _) in &mut self.order {
                    if let Some(next) = mutation.rewrite(path) {
                        *path = next;
                    }
                }
            }
        }
        self.sync_snapshot();
    }
}

/// Returns `true` if `prefix` (the slice before `#`) is outside any JSON bracket selector
/// or single/double-quoted key, meaning `#` separates `<file>#<request_id>.response...`.
pub(crate) fn is_cross_file_hash_prefix(prefix: &str) -> bool {
    let mut in_quote: Option<u8> = None;
    let mut escaped = false;
    let mut bracket_depth: usize = 0;
    for b in prefix.bytes() {
        if let Some(q) = in_quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                in_quote = None;
            }
        } else {
            match b {
                b'[' => bracket_depth += 1,
                b']' => bracket_depth = bracket_depth.saturating_sub(1),
                b'"' | b'\'' if bracket_depth > 0 => in_quote = Some(b),
                _ => {}
            }
        }
    }
    in_quote.is_none() && bracket_depth == 0
}

/// Request identifier used with `# @name <id>` and `{{<id>.response...}}`.
/// Disallows dots, spaces, and `#` so `.response.` parsing is unambiguous.
pub fn is_valid_request_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars
        .next()
        .is_some_and(|ch| ch.is_alphabetic() || ch == '_')
        && chars.all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-'))
}

/// Point the `{{<old>.response...}}` placeholders in `text` to `new`. Returns how many changed.
/// References to requests in other files are left alone.
pub fn rename_references(text: &mut String, old: &str, new: &str) -> usize {
    if old.is_empty() || old == new {
        return 0;
    }
    let mut output = String::with_capacity(text.len());
    let mut copied = 0;
    let mut cursor = 0;
    let mut count = 0;
    while let Some(rel_open) = text[cursor..].find("{{") {
        let open = cursor + rel_open;
        let after_open = open + 2;
        let Some(rel_close) = text[after_open..].find("}}") else {
            break;
        };
        let close = after_open + rel_close;
        let inner = &text[after_open..close];
        let trimmed = inner.trim();
        let matches = matches!(
            ResponseRef::parse(trimmed),
            Ok(Some(parsed)) if parsed.file.is_none() && parsed.request_id == old
        );
        if matches {
            let trimmed_start = inner.len() - inner.trim_start().len();
            let start = after_open + trimmed_start;
            output.push_str(&text[copied..start]);
            output.push_str(new);
            copied = start + old.len();
            count += 1;
        }
        cursor = close + 2;
    }
    if count > 0 {
        output.push_str(&text[copied..]);
        *text = output;
    }
    count
}

/// A valid request identifier made from a request's title, such as `get_token` for "Get token".
/// Adds a number when `is_taken` already knows the plain one.
pub fn suggest_request_id(title: &str, is_taken: impl Fn(&str) -> bool) -> String {
    const MAX_CHARS: usize = 40;
    let mut id = String::new();
    for ch in title.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            id.push(ch);
        } else if !id.is_empty() && !id.ends_with('_') {
            id.push('_');
        }
    }
    let short: String = id.chars().take(MAX_CHARS).collect();
    let mut id = short.trim_end_matches('_').to_owned();
    if id.is_empty() {
        id.push_str("request");
    } else if !is_valid_request_id(&id) {
        id.insert_str(0, "request_");
    }
    if !is_taken(&id) {
        return id;
    }
    (2..)
        .map(|n| format!("{id}_{n}"))
        .find(|numbered| !is_taken(numbered))
        .expect("some number is free")
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renaming_references_touches_only_that_request_in_this_file() {
        let mut text =
            "{{a.response.body}} {{ a.response.status }} {\"k\":{{a.response.body.$.x}}} \
            {{ab.response.body}} {{a}} {{a.responses}} {{b.http#a.response.body}} a.response.body é"
                .to_owned();
        assert_eq!(rename_references(&mut text, "a", "néw"), 3);
        assert_eq!(
            text,
            "{{néw.response.body}} {{ néw.response.status }} {\"k\":{{néw.response.body.$.x}}} \
            {{ab.response.body}} {{a}} {{a.responses}} {{b.http#a.response.body}} a.response.body é"
        );
        assert_eq!(rename_references(&mut text, "a", "b"), 0);
    }

    #[test]
    fn suggested_request_ids_are_valid_and_unique() {
        let suggest =
            |title: &str| suggest_request_id(title, |id| id == "taken" || id == "taken_2");
        assert_eq!(
            suggest("Get token – Management API"),
            "get_token_management_api"
        );
        assert_eq!(suggest("Taken!"), "taken_3");
        assert_eq!(suggest("2FA"), "request_2fa");
        assert_eq!(suggest("Événement"), "événement");
        for title in ["", " - ", "a\u{301}b", "İ", &"long ".repeat(30)] {
            let id = suggest(title);
            assert!(is_valid_request_id(&id) && id.chars().count() <= 48, "{id}");
        }
    }

    fn json_response(status: u16, body: &str) -> CachedResponse {
        CachedResponse {
            status,
            headers: vec![
                ("Content-Type".into(), "application/json".into()),
                ("X-Auth-Token".into(), "hdr-secret-123".into()),
                ("X-Multi".into(), "first".into()),
                ("X-Multi".into(), "second".into()),
            ],
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn parses_same_file_and_cross_file_response_refs() {
        assert_eq!(ResponseRef::parse("baseUrl").unwrap(), None);
        assert_eq!(ResponseRef::parse("foo.bar").unwrap(), None);

        let same = ResponseRef::parse("getToken.response.body.$.access_token")
            .unwrap()
            .unwrap();
        assert_eq!(same.file, None);
        assert_eq!(same.request_id, "getToken");
        assert_eq!(
            same.selector,
            ResponseSelector::BodyJson(vec![JsonSegment::Key("access_token".into())])
        );

        let cross = ResponseRef::parse(
            "auth/login.http#getToken.response.body.data.items[0][\"access-token\"]",
        )
        .unwrap()
        .unwrap();
        assert_eq!(cross.file, Some(PathBuf::from("auth/login.http")));
        assert_eq!(cross.request_id, "getToken");
        assert_eq!(
            cross.selector,
            ResponseSelector::BodyJson(vec![
                JsonSegment::Key("data".into()),
                JsonSegment::Key("items".into()),
                JsonSegment::Index(0),
                JsonSegment::Key("access-token".into()),
            ])
        );

        let root_index = ResponseRef::parse("list.response.body[2].id")
            .unwrap()
            .unwrap();
        assert_eq!(
            root_index.selector,
            ResponseSelector::BodyJson(vec![JsonSegment::Index(2), JsonSegment::Key("id".into()),])
        );

        let dollar_index = ResponseRef::parse("list.response.body.$[0].id")
            .unwrap()
            .unwrap();
        assert_eq!(
            dollar_index.selector,
            ResponseSelector::BodyJson(vec![JsonSegment::Index(0), JsonSegment::Key("id".into()),])
        );

        let header = ResponseRef::parse("getToken.response.headers.X-Auth-Token")
            .unwrap()
            .unwrap();
        assert_eq!(
            header.selector,
            ResponseSelector::Header("X-Auth-Token".into())
        );

        assert_eq!(
            ResponseRef::parse("getToken.response.body")
                .unwrap()
                .unwrap()
                .selector,
            ResponseSelector::BodyRaw
        );
        assert_eq!(
            ResponseRef::parse("getToken.response.status")
                .unwrap()
                .unwrap()
                .selector,
            ResponseSelector::Status
        );
    }

    #[test]
    fn rejects_invalid_paths_names_and_selectors() {
        for bad in [
            "getToken.response",
            "getToken.response.",
            "getToken.response.unknown",
            "getToken.response.body.",
            "getToken.response.body.$.",
            "getToken.response.body..a",
            "getToken.response.body.a.",
            "getToken.response.body[abc]",
            "getToken.response.body[0",
            "getToken.response.body[\"unclosed]",
            "getToken.response.headers.",
            "getToken.response.headers.Bad Header",
            "1bad.response.body.token",
            "bad.name.response.body.token",
            "../outside.http#getToken.response.body.token",
            "/abs/login.http#getToken.response.body.token",
            "auth\\login.http#getToken.response.body.token",
            "auth/login.txt#getToken.response.body.token",
            "auth//login.http#getToken.response.body.token",
            "#getToken.response.body.token",
        ] {
            assert!(ResponseRef::parse(bad).is_err(), "expected error for {bad}");
        }
    }

    fn extract_uncached(reference: &ResponseRef, response: &CachedResponse) -> Result<String> {
        let mut json_cache = HashMap::new();
        reference.extract_with_json_cache(response, Path::new("test.http"), &mut json_cache)
    }

    #[test]
    fn extracts_json_headers_body_and_status_safely() {
        let resp = json_response(
            200,
            r#"{"access_token":"jwt-secret","count":42,"ok":true,"empty":null,"nested":{"items":[{"access-token":"nested-val"}]}}"#,
        );
        let extract =
            |expr: &str| extract_uncached(&ResponseRef::parse(expr).unwrap().unwrap(), &resp);
        assert_eq!(
            extract("r.response.body.access_token").unwrap(),
            "jwt-secret"
        );
        assert_eq!(
            extract("r.response.body.$.access_token").unwrap(),
            "jwt-secret"
        );
        assert_eq!(extract("r.response.body.count").unwrap(), "42");
        assert_eq!(extract("r.response.body.ok").unwrap(), "true");
        assert_eq!(
            extract("r.response.body.nested.items[0][\"access-token\"]").unwrap(),
            "nested-val"
        );
        assert_eq!(
            extract("r.response.headers.x-auth-token").unwrap(),
            "hdr-secret-123"
        );
        assert_eq!(extract("r.response.headers.X-Multi").unwrap(), "first");
        assert_eq!(extract("r.response.status").unwrap(), "200");
        assert!(extract("r.response.body").unwrap().starts_with('{'));

        // Missing, null, out-of-bounds, and binary errors never leak values.
        let err = format!("{:#}", extract("r.response.body.missing").unwrap_err());
        assert!(
            err.contains("missing") && !err.contains("jwt-secret"),
            "{err}"
        );
        assert!(extract("r.response.body.empty").is_err());
        assert!(extract("r.response.body.nested.items[5]").is_err());
        assert!(extract("r.response.headers.X-Missing").is_err());

        let binary = CachedResponse {
            status: 200,
            headers: vec![],
            body: vec![0xff, 0x00, 0x01],
        };
        assert!(
            extract_uncached(
                &ResponseRef::parse("r.response.body").unwrap().unwrap(),
                &binary
            )
            .is_err()
        );
    }

    #[test]
    fn cache_evicts_oldest_and_updates_on_file_and_dir_mutations() {
        let mut cache = ResponseCache::default();
        cache.insert(
            PathBuf::from("auth/login.http"),
            "getToken".into(),
            json_response(200, r#"{"token":"one"}"#),
        );
        cache.insert(
            PathBuf::from("auth/other.http"),
            "other".into(),
            json_response(200, r#"{"token":"two"}"#),
        );
        assert_eq!(cache.len(), 2);

        cache.apply_path_mutation(PathMutation::FileRenamed {
            old: Path::new("auth/login.http"),
            new: Path::new("auth/token.http"),
        });
        assert!(!cache.contains(Path::new("auth/login.http"), "getToken"));
        assert!(cache.contains(Path::new("auth/token.http"), "getToken"));

        cache.apply_path_mutation(PathMutation::DirRenamed {
            old: Path::new("auth"),
            new: Path::new("identity"),
        });
        assert!(cache.contains(Path::new("identity/token.http"), "getToken"));
        assert!(cache.contains(Path::new("identity/other.http"), "other"));

        cache.apply_path_mutation(PathMutation::FileDeleted(Path::new("identity/other.http")));
        assert_eq!(cache.len(), 1);

        cache.apply_path_mutation(PathMutation::DirDeleted(Path::new("identity")));
        assert!(cache.is_empty());

        // Entry count cap evicts oldest entries.
        for i in 0..(MAX_CACHE_ENTRIES + 5) {
            cache.insert(
                PathBuf::from("a.http"),
                format!("req_{i}"),
                json_response(200, "{}"),
            );
        }
        assert_eq!(cache.len(), MAX_CACHE_ENTRIES);
        assert!(!cache.contains(Path::new("a.http"), "req_0"));
        assert!(cache.contains(
            Path::new("a.http"),
            &format!("req_{}", MAX_CACHE_ENTRIES + 4)
        ));
    }

    #[test]
    fn parses_dot_response_filenames_root_dollar_and_dollar_keys() {
        let parsed = ResponseRef::parse("api.response.http#getToken.response.body.id")
            .unwrap()
            .unwrap();
        assert_eq!(parsed.file, Some(PathBuf::from("api.response.http")));
        assert_eq!(parsed.request_id, "getToken");
        assert_eq!(
            parsed.selector,
            ResponseSelector::BodyJson(vec![JsonSegment::Key("id".into())])
        );

        let hash_in_key = ResponseRef::parse(r#"getToken.response.body["a#b.response.c"]"#)
            .unwrap()
            .unwrap();
        assert_eq!(hash_in_key.file, None);
        assert_eq!(
            hash_in_key.selector,
            ResponseSelector::BodyJson(vec![JsonSegment::Key("a#b.response.c".into())])
        );

        let single_quoted_bracket_hash =
            ResponseRef::parse("getToken.response.body['a]b#c.response.d']")
                .unwrap()
                .unwrap();
        assert_eq!(single_quoted_bracket_hash.file, None);
        assert_eq!(
            single_quoted_bracket_hash.selector,
            ResponseSelector::BodyJson(vec![JsonSegment::Key("a]b#c.response.d".into())])
        );

        let double_quoted_bracket_hash =
            ResponseRef::parse(r#"getToken.response.body["a]b#c.response.d"]"#)
                .unwrap()
                .unwrap();
        assert_eq!(double_quoted_bracket_hash.file, None);
        assert_eq!(
            double_quoted_bracket_hash.selector,
            ResponseSelector::BodyJson(vec![JsonSegment::Key("a]b#c.response.d".into())])
        );

        let root_ref = ResponseRef::parse("getToken.response.body.$")
            .unwrap()
            .unwrap();
        let resp = json_response(200, r#"{"$id":"abc"}"#);
        assert_eq!(
            extract_uncached(&root_ref, &resp).unwrap(),
            r#"{"$id":"abc"}"#
        );

        let dollar_key = ResponseRef::parse("getToken.response.body.$id")
            .unwrap()
            .unwrap();
        assert_eq!(extract_uncached(&dollar_key, &resp).unwrap(), "abc");
    }

    #[test]
    fn rename_collision_keeps_total_bytes_and_order_consistent() {
        let mut cache = ResponseCache::default();
        cache.insert(
            PathBuf::from("a.http"),
            "r".into(),
            json_response(200, "12345"),
        );
        cache.insert(
            PathBuf::from("b.http"),
            "r".into(),
            json_response(200, "1234567890"),
        );
        assert_eq!(cache.total_bytes, 15);

        cache.apply_path_mutation(PathMutation::FileRenamed {
            old: Path::new("a.http"),
            new: Path::new("b.http"),
        });
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.total_bytes, 5);
        assert_eq!(cache.order.len(), 1);
        assert_eq!(cache.get(Path::new("b.http"), "r").unwrap().body, b"12345");
    }

    #[test]
    fn revision_advances_only_on_actual_cache_mutations() {
        let mut cache = ResponseCache::default();
        let r0 = cache.revision();
        cache.clear();
        assert_eq!(cache.revision(), r0);
        assert!(!cache.remove(Path::new("missing.http"), "r"));
        assert_eq!(cache.revision(), r0);

        cache.insert(
            PathBuf::from("a.http"),
            "login".into(),
            json_response(200, "{}"),
        );
        let r1 = cache.revision();
        assert!(r1 > r0);
        assert!(
            cache
                .keys_arc()
                .contains(&(PathBuf::from("a.http"), "login".into()))
        );

        cache.apply_path_mutation(PathMutation::FileRenamed {
            old: Path::new("other.http"),
            new: Path::new("other2.http"),
        });
        assert_eq!(cache.revision(), r1);
        cache.apply_path_mutation(PathMutation::FileRenamed {
            old: Path::new("a.http"),
            new: Path::new("b.http"),
        });
        assert!(cache.revision() > r1);
    }

    #[test]
    fn extracts_selectors_from_yaml_responses_and_reports_invalid_yaml() {
        let yaml_resp = CachedResponse {
            status: 200,
            headers: vec![(
                "Content-Type".into(),
                "application/yaml; charset=utf-8".into(),
            )],
            body: b"user:\n  id: 42\n  handle: ada\nalias_user: &u\n  role: admin\ncopy: *u\n"
                .to_vec(),
        };
        let extract =
            |expr: &str| extract_uncached(&ResponseRef::parse(expr).unwrap().unwrap(), &yaml_resp);
        assert_eq!(extract("profile.response.body.$.user.id").unwrap(), "42");
        assert_eq!(extract("profile.response.body.user.handle").unwrap(), "ada");
        assert_eq!(extract("profile.response.body.copy.role").unwrap(), "admin");

        let mut json_cache = HashMap::new();
        let cached_ref = ResponseRef::parse("profile.response.body.$.user.handle")
            .unwrap()
            .unwrap();
        assert_eq!(
            cached_ref
                .extract_with_json_cache(&yaml_resp, Path::new("profile.http"), &mut json_cache)
                .unwrap(),
            "ada"
        );
        assert_eq!(json_cache.len(), 1);

        let multi_doc = CachedResponse {
            status: 200,
            headers: vec![("content-type".into(), "text/yaml".into())],
            body: b"---\nid: first\n---\nid: second\n".to_vec(),
        };
        let second = ResponseRef::parse("stream.response.body.$[1].id")
            .unwrap()
            .unwrap();
        assert_eq!(extract_uncached(&second, &multi_doc).unwrap(), "second");

        let broken_yaml = CachedResponse {
            status: 200,
            headers: vec![("Content-Type".into(), "application/yaml".into())],
            body: b"key: [unclosed".to_vec(),
        };
        let err = format!("{:#}", extract_uncached(&second, &broken_yaml).unwrap_err());
        assert!(err.contains("not valid YAML"), "err={err}");
    }

    #[test]
    fn rename_references_rewrites_only_balanced_same_file_placeholders() {
        let mut text = concat!(
            "Authorization: Bearer {{ old.response.body.token }}\n",
            "X-Multi: {{\n  old.response.headers.X-Id\n}}\n",
            "X-Other: {{other.http#old.response.body.token}}\n",
            "X-FilePrefix: {{old.response.http#x.response.body.token}}\n",
            "X-Unclosed: {{old.response.body.token\n",
        )
        .to_owned();
        assert_eq!(rename_references(&mut text, "", "ignored"), 0);
        assert_eq!(rename_references(&mut text, "old", "new_id"), 2);
        assert!(text.contains("{{ new_id.response.body.token }}"));
        assert!(text.contains("{{\n  new_id.response.headers.X-Id\n}}"));
        assert!(text.contains("{{other.http#old.response.body.token}}"));
        assert!(text.contains("{{old.response.http#x.response.body.token}}"));
        assert!(text.contains("X-Unclosed: {{old.response.body.token\n"));
    }
}
