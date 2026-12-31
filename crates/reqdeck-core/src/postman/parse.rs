use crate::{fs_safe, importer::slugify};
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value};
use std::path::Path;

pub const MAX_COLLECTION_BYTES: u64 = fs_safe::MAX_TEXT_FILE_BYTES;
pub const MAX_FOLDER_DEPTH: usize = 32;

/// A validated Postman Collection v2.1 (or compatible v2.0) loaded into memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostmanCollection {
    pub name: String,
    pub description: Option<String>,
    pub default_slug: String,
    pub items: Vec<PostmanItem>,
    pub variables: Vec<PostmanVariable>,
    pub auth: Option<PostmanAuth>,
    pub events: Vec<PostmanEvent>,
    pub warnings: Vec<String>,
}

impl PostmanCollection {
    /// Returns `true` if the collection, any folder, or any request contains non-empty scripts.
    pub fn has_scripts(&self) -> bool {
        !self.events.is_empty() || items_have_scripts(&self.items)
    }

    /// Returns `true` if the collection defines any collection-level variables.
    pub fn has_variables(&self) -> bool {
        !self.variables.is_empty()
    }
}

fn items_have_scripts(items: &[PostmanItem]) -> bool {
    items.iter().any(|item| match item {
        PostmanItem::Folder(folder) => {
            !folder.events.is_empty() || items_have_scripts(&folder.items)
        }
        PostmanItem::Request(req) => !req.events.is_empty(),
    })
}

/// A validated Postman Environment JSON loaded into memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostmanEnvironment {
    pub name: String,
    pub default_slug: String,
    pub values: Vec<PostmanVariable>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PostmanItem {
    Folder(PostmanFolder),
    Request(Box<PostmanRequestItem>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostmanFolder {
    pub name: String,
    pub description: Option<String>,
    pub items: Vec<PostmanItem>,
    pub auth: Option<PostmanAuth>,
    pub events: Vec<PostmanEvent>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostmanRequestItem {
    pub name: String,
    pub description: Option<String>,
    pub request: PostmanRequest,
    pub events: Vec<PostmanEvent>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostmanRequest {
    pub method: String,
    pub url: PostmanUrl,
    pub headers: Vec<PostmanKeyValue>,
    pub body: Option<PostmanBody>,
    pub auth: Option<PostmanAuth>,
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PostmanUrl {
    pub raw: String,
    pub protocol: Option<String>,
    pub host: Vec<String>,
    pub port: Option<String>,
    pub path: Vec<String>,
    pub query: Vec<PostmanKeyValue>,
    pub variables: Vec<PostmanVariable>,
    pub hash: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostmanVariable {
    pub key: String,
    pub value: String,
    pub enabled: bool,
    pub is_secret: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostmanKeyValue {
    pub key: String,
    pub value: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostmanFormParam {
    pub key: String,
    pub value: String,
    pub src: Option<String>,
    pub is_file: bool,
    pub content_type: Option<String>,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PostmanBody {
    Raw {
        content: String,
        language: Option<String>,
    },
    UrlEncoded(Vec<PostmanKeyValue>),
    FormData(Vec<PostmanFormParam>),
    File {
        src: Option<String>,
    },
    GraphQl {
        query: String,
        variables: Option<String>,
    },
    Unsupported(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiKeyLocation {
    Header,
    Query,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PostmanAuth {
    NoAuth,
    Bearer {
        token: String,
    },
    Basic {
        username: String,
        password: String,
    },
    ApiKey {
        key: String,
        value: String,
        location: ApiKeyLocation,
    },
    Unsupported(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostmanEventKind {
    PreRequest,
    Test,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostmanEvent {
    pub listen: PostmanEventKind,
    pub lines: Vec<String>,
}

/// Load and validate a Postman Collection v2.1 JSON file from disk.
pub fn load_collection(path: &Path) -> Result<PostmanCollection> {
    let source = fs_safe::read_utf8_bounded(
        path,
        MAX_COLLECTION_BYTES,
        &path.display().to_string(),
        "8 MiB Postman collection limit",
    )?;
    let hint_stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(strip_postman_suffix)
        .filter(|s| !s.is_empty());
    load_collection_str(&source, hint_stem)
}

/// Parse and validate a Postman Collection v2.1 JSON string.
pub fn load_collection_str(source: &str, hint_stem: Option<&str>) -> Result<PostmanCollection> {
    if source.len() as u64 > MAX_COLLECTION_BYTES {
        bail!("Postman collection exceeds the 8 MiB limit");
    }
    let trimmed = crate::strip_utf8_bom(source);
    let root: Value =
        serde_json::from_str(trimmed).context("Invalid JSON in Postman collection")?;
    let Some(obj) = root.as_object() else {
        bail!("Not a valid Postman collection (root must be a JSON object)");
    };

    if obj.get("_postman_variable_scope").and_then(Value::as_str) == Some("environment")
        || (!obj.contains_key("info") && !obj.contains_key("item") && obj.contains_key("values"))
    {
        bail!(
            "This looks like a Postman Environment file; select a Postman Collection v2.1 JSON file instead."
        );
    }

    if obj.contains_key("requests") && obj.contains_key("order") && !obj.contains_key("item") {
        bail!(
            "Postman Collection v1.0 is not supported; export the collection as Collection v2.1 first."
        );
    }

    let Some(info) = obj.get("info").and_then(Value::as_object) else {
        bail!("Not a valid Postman Collection v2.1 document (missing 'info' object)");
    };

    if let Some(schema) = info.get("schema").and_then(Value::as_str)
        && schema.contains("/v1.")
    {
        bail!(
            "Postman Collection v1 is not supported; export the collection as Collection v2.1 first."
        );
    }

    let Some(raw_items) = obj.get("item").and_then(Value::as_array) else {
        bail!("Not a valid Postman Collection v2.1 document (missing 'item' array)");
    };

    let raw_name = info
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let name = raw_name
        .or(hint_stem)
        .unwrap_or("Postman Collection")
        .to_owned();
    let default_slug = slugify(raw_name.or(hint_stem).unwrap_or("postman"), "postman");
    let description = parse_description(info.get("description"));

    let mut warnings = Vec::new();
    let items = parse_items(raw_items, 0, &mut warnings);
    let variables = parse_variables(obj.get("variable"), true);
    let auth = obj.get("auth").and_then(parse_auth);
    let events = parse_events(obj.get("event"));

    Ok(PostmanCollection {
        name,
        description,
        default_slug,
        items,
        variables,
        auth,
        events,
        warnings,
    })
}

/// Load and validate a Postman Environment JSON file from disk.
pub fn load_environment(path: &Path) -> Result<PostmanEnvironment> {
    let source = fs_safe::read_utf8_bounded(
        path,
        MAX_COLLECTION_BYTES,
        &path.display().to_string(),
        "8 MiB Postman environment limit",
    )?;
    let hint_stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(strip_postman_suffix)
        .filter(|s| !s.is_empty());
    load_environment_str(&source, hint_stem)
}

/// Parse and validate a Postman Environment JSON string.
pub fn load_environment_str(source: &str, hint_stem: Option<&str>) -> Result<PostmanEnvironment> {
    if source.len() as u64 > MAX_COLLECTION_BYTES {
        bail!("Postman environment exceeds the 8 MiB limit");
    }
    let trimmed = crate::strip_utf8_bom(source);
    let root: Value =
        serde_json::from_str(trimmed).context("Invalid JSON in Postman environment")?;
    let Some(obj) = root.as_object() else {
        bail!("Not a valid Postman environment (root must be a JSON object)");
    };

    if obj.contains_key("info") && obj.contains_key("item") && !obj.contains_key("values") {
        bail!(
            "This looks like a Postman Collection file; select a Postman Environment JSON file instead."
        );
    }

    let Some(raw_values) = obj.get("values").and_then(Value::as_array) else {
        bail!("Not a valid Postman environment (missing 'values' array)");
    };

    let raw_name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let name = raw_name.or(hint_stem).unwrap_or("environment").to_owned();
    let default_slug = slugify(
        raw_name.or(hint_stem).unwrap_or("environment"),
        "environment",
    );

    let mut values = Vec::with_capacity(raw_values.len());
    for entry in raw_values {
        let Some(map) = entry.as_object() else {
            continue;
        };
        let key = map
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        if key.is_empty() {
            continue;
        }
        let value = value_to_string(map.get("value"));
        let enabled = map.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let is_secret = map
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| t.eq_ignore_ascii_case("secret"));
        values.push(PostmanVariable {
            key,
            value,
            enabled,
            is_secret,
        });
    }

    Ok(PostmanEnvironment {
        name,
        default_slug,
        values,
    })
}

pub(super) fn strip_postman_suffix(stem: &str) -> &str {
    for suffix in [".postman_collection", ".postman_environment"] {
        if stem.len() > suffix.len() {
            let split = stem.len() - suffix.len();
            if stem.is_char_boundary(split) && stem[split..].eq_ignore_ascii_case(suffix) {
                return &stem[..split];
            }
        }
    }
    stem
}

fn parse_items(raw: &[Value], depth: usize, warnings: &mut Vec<String>) -> Vec<PostmanItem> {
    if depth >= MAX_FOLDER_DEPTH {
        warnings.push(format!(
            "Skipped nested Postman folder items beyond maximum depth ({MAX_FOLDER_DEPTH})"
        ));
        return Vec::new();
    }

    let mut out = Vec::new();
    for entry in raw {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Untitled")
            .to_owned();
        let description = parse_description(obj.get("description"));
        let events = parse_events(obj.get("event"));

        if let Some(raw_req) = obj.get("request") {
            let request = parse_request(raw_req);
            if obj
                .get("item")
                .and_then(Value::as_array)
                .is_some_and(|arr| !arr.is_empty())
            {
                warnings.push(format!(
                    "Item '{name}' had both 'request' and nested 'item' entries; imported as a request"
                ));
            }
            out.push(PostmanItem::Request(Box::new(PostmanRequestItem {
                name,
                description,
                request,
                events,
            })));
        } else if let Some(children) = obj.get("item").and_then(Value::as_array) {
            let auth = obj.get("auth").and_then(parse_auth);
            let items = parse_items(children, depth + 1, warnings);
            out.push(PostmanItem::Folder(PostmanFolder {
                name,
                description,
                items,
                auth,
                events,
            }));
        }
    }
    out
}

fn parse_request(raw: &Value) -> PostmanRequest {
    if let Some(url_str) = raw.as_str() {
        return PostmanRequest {
            method: "GET".into(),
            url: PostmanUrl {
                raw: url_str.to_owned(),
                ..PostmanUrl::default()
            },
            headers: Vec::new(),
            body: None,
            auth: None,
            description: None,
        };
    }

    let Some(obj) = raw.as_object() else {
        return PostmanRequest {
            method: "GET".into(),
            url: PostmanUrl::default(),
            headers: Vec::new(),
            body: None,
            auth: None,
            description: None,
        };
    };

    let method = obj
        .get("method")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_uppercase)
        .unwrap_or_else(|| "GET".into());

    let url = obj.get("url").map(parse_url).unwrap_or_default();
    let headers = parse_headers(obj.get("header"));
    let body = obj.get("body").and_then(parse_body);
    let auth = obj.get("auth").and_then(parse_auth);
    let description = parse_description(obj.get("description"));

    PostmanRequest {
        method,
        url,
        headers,
        body,
        auth,
        description,
    }
}

fn parse_url(raw: &Value) -> PostmanUrl {
    if let Some(s) = raw.as_str() {
        return PostmanUrl {
            raw: s.to_owned(),
            ..PostmanUrl::default()
        };
    }
    let Some(obj) = raw.as_object() else {
        return PostmanUrl::default();
    };

    let raw_str = obj
        .get("raw")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let protocol = obj
        .get("protocol")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let host = parse_string_or_vec(obj.get("host"));
    let port = obj
        .get("port")
        .map(|v| value_to_string(Some(v)))
        .filter(|s| !s.trim().is_empty());
    let path = parse_string_or_vec(obj.get("path"));
    let query = parse_kv_array(obj.get("query"));
    let variables = parse_variables(obj.get("variable"), false);
    let hash = obj
        .get("hash")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    PostmanUrl {
        raw: raw_str,
        protocol,
        host,
        port,
        path,
        query,
        variables,
        hash,
    }
}

fn parse_string_or_vec(raw: Option<&Value>) -> Vec<String> {
    match raw {
        Some(Value::String(s)) if !s.is_empty() => vec![s.clone()],
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Object(obj) => obj.get("value").and_then(Value::as_str).map(str::to_owned),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn parse_headers(raw: Option<&Value>) -> Vec<PostmanKeyValue> {
    match raw {
        Some(Value::Array(_)) => parse_kv_array(raw),
        Some(Value::String(s)) => s
            .lines()
            .filter_map(|line| {
                let (k, v) = line.split_once(':')?;
                let key = k.trim();
                if key.is_empty() {
                    return None;
                }
                Some(PostmanKeyValue {
                    key: key.to_owned(),
                    value: v.trim().to_owned(),
                    enabled: true,
                })
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn parse_kv_array(raw: Option<&Value>) -> Vec<PostmanKeyValue> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let key = obj
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if key.is_empty() {
            continue;
        }
        let value = value_to_string(obj.get("value"));
        let disabled = obj
            .get("disabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        out.push(PostmanKeyValue {
            key,
            value,
            enabled: !disabled,
        });
    }
    out
}

fn parse_variables(raw: Option<&Value>, check_disabled: bool) -> Vec<PostmanVariable> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let key = obj
            .get("key")
            .or_else(|| obj.get("id"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        if key.is_empty() {
            continue;
        }
        let value = value_to_string(obj.get("value"));
        let enabled = if check_disabled {
            !obj.get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        } else {
            true
        };
        let is_secret = obj
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| t.eq_ignore_ascii_case("secret"));
        out.push(PostmanVariable {
            key,
            value,
            enabled,
            is_secret,
        });
    }
    out
}

fn parse_body(raw: &Value) -> Option<PostmanBody> {
    let obj = raw.as_object()?;
    if obj
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let mode = obj.get("mode").and_then(Value::as_str).unwrap_or("none");
    match mode {
        "none" | "" => None,
        "raw" => {
            let content = obj
                .get("raw")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if content.is_empty() {
                return None;
            }
            let language = obj
                .get("options")
                .and_then(|o| o.get("raw"))
                .and_then(|r| r.get("language"))
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase);
            Some(PostmanBody::Raw { content, language })
        }
        "urlencoded" => {
            let params = parse_kv_array(obj.get("urlencoded"));
            if params.is_empty() {
                None
            } else {
                Some(PostmanBody::UrlEncoded(params))
            }
        }
        "formdata" => {
            let arr = obj.get("formdata").and_then(Value::as_array)?;
            let mut params = Vec::with_capacity(arr.len());
            for entry in arr {
                let Some(map) = entry.as_object() else {
                    continue;
                };
                let key = map
                    .get("key")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if key.is_empty() {
                    continue;
                }
                let is_file = map
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|t| t.eq_ignore_ascii_case("file"));
                let value = value_to_string(map.get("value"));
                let src = match map.get("src") {
                    Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
                    Some(Value::Array(a)) => a
                        .first()
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned),
                    _ => None,
                };
                let content_type = map
                    .get("contentType")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let enabled = !map
                    .get("disabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                params.push(PostmanFormParam {
                    key,
                    value,
                    src,
                    is_file,
                    content_type,
                    enabled,
                });
            }
            if params.is_empty() {
                None
            } else {
                Some(PostmanBody::FormData(params))
            }
        }
        "file" => {
            let src = obj
                .get("file")
                .and_then(|f| f.get("src"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned);
            Some(PostmanBody::File { src })
        }
        "graphql" => {
            let gql = obj.get("graphql").and_then(Value::as_object)?;
            let query = gql
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let variables = gql
                .get("variables")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if query.is_empty() && variables.is_none() {
                None
            } else {
                Some(PostmanBody::GraphQl { query, variables })
            }
        }
        other => Some(PostmanBody::Unsupported(other.to_owned())),
    }
}

fn parse_auth(raw: &Value) -> Option<PostmanAuth> {
    let obj = raw.as_object()?;
    let auth_type = obj.get("type").and_then(Value::as_str)?.trim();
    if auth_type.is_empty() {
        return None;
    }
    match auth_type.to_ascii_lowercase().as_str() {
        "noauth" => Some(PostmanAuth::NoAuth),
        "bearer" => {
            let params = auth_params(obj.get("bearer"));
            let token = params.get("token").cloned().unwrap_or_default();
            Some(PostmanAuth::Bearer { token })
        }
        "basic" => {
            let params = auth_params(obj.get("basic"));
            let username = params.get("username").cloned().unwrap_or_default();
            let password = params.get("password").cloned().unwrap_or_default();
            Some(PostmanAuth::Basic { username, password })
        }
        "apikey" => {
            let params = auth_params(obj.get("apikey"));
            let key = params
                .get("key")
                .filter(|s| !s.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| "X-API-Key".into());
            let value = params.get("value").cloned().unwrap_or_default();
            let location = match params.get("in").map(|s| s.to_ascii_lowercase()).as_deref() {
                Some("query") => ApiKeyLocation::Query,
                _ => ApiKeyLocation::Header,
            };
            Some(PostmanAuth::ApiKey {
                key,
                value,
                location,
            })
        }
        other => Some(PostmanAuth::Unsupported(other.to_owned())),
    }
}

/// Supports both Postman v2.1 (`[{"key": "token", "value": "..."}]`) and v2.0 (`{"token": "..."}`).
fn auth_params(raw: Option<&Value>) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    match raw {
        Some(Value::Array(arr)) => {
            for item in arr {
                if let Some(obj) = item.as_object()
                    && let Some(k) = obj.get("key").and_then(Value::as_str)
                {
                    out.insert(k.to_owned(), value_to_string(obj.get("value")));
                }
            }
        }
        Some(Value::Object(map)) => {
            for (k, v) in map {
                out.insert(k.clone(), value_to_string(Some(v)));
            }
        }
        _ => {}
    }
    out
}

fn parse_events(raw: Option<&Value>) -> Vec<PostmanEvent> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        if obj
            .get("disabled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        let listen = match obj.get("listen").and_then(Value::as_str) {
            Some("prerequest") => PostmanEventKind::PreRequest,
            Some("test") => PostmanEventKind::Test,
            _ => continue,
        };
        let Some(script) = obj.get("script").and_then(Value::as_object) else {
            continue;
        };
        let lines = extract_script_lines(script);
        if lines.iter().any(|l| !l.trim().is_empty()) {
            out.push(PostmanEvent { listen, lines });
        }
    }
    out
}

/// Split JS script text on all ECMAScript line terminators (`\r\n`, `\n`, `\r`, `\u{2028}`, `\u{2029}`).
pub(crate) fn split_js_lines(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(std::mem::take(&mut current));
            }
            '\n' | '\u{2028}' | '\u{2029}' => {
                out.push(std::mem::take(&mut current));
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn extract_script_lines(script: &Map<String, Value>) -> Vec<String> {
    match script.get("exec") {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .flat_map(split_js_lines)
            .collect(),
        Some(Value::String(s)) => split_js_lines(s),
        _ => Vec::new(),
    }
}

fn parse_description(raw: Option<&Value>) -> Option<String> {
    let text = match raw {
        Some(Value::String(s)) => s.as_str(),
        Some(Value::Object(obj)) => obj.get("content").and_then(Value::as_str)?,
        _ => return None,
    };
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn value_to_string(raw: Option<&Value>) -> String {
    match raw {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}
