use super::{
    ImportOptions, ImportPlan, OpenApiSpec, PlannedFile,
    resolve::Resolver,
    schema::{parameter_example, synthesize_media_value},
};
use anyhow::{Result, bail};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
};

const HTTP_METHODS: &[&str] = &[
    "get", "post", "put", "patch", "delete", "head", "options", "trace",
];

const MAX_DESCRIPTION_CHARS: usize = 200;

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

/// Sanitize a parameter name into a valid Posterman variable name (`env::is_valid_name`).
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

struct OperationEntry {
    method: String,
    path: String,
    operation: Value,
    parameters: Vec<Value>,
}

enum AuthKind {
    Bearer,
    Basic,
    ApiKeyHeader(String),
    ApiKeyQuery(String),
    ApiKeyCookie(String),
}

pub fn plan_import(spec: &OpenApiSpec, options: &ImportOptions) -> Result<ImportPlan> {
    if options.target_folder.as_os_str().is_empty() {
        bail!("Enter a target folder path");
    }
    if options.generate_env && options.env_path.as_os_str().is_empty() {
        bail!("Enter an environment file path");
    }

    let mut resolver = Resolver::new(&spec.root);
    let mut grouped: BTreeMap<String, Vec<OperationEntry>> = BTreeMap::new();
    let mut encountered_tags: Vec<String> = Vec::new();

    if let Some(paths) = spec.root.get("paths").and_then(Value::as_object) {
        for (path_key, raw_path_item) in paths {
            if !path_key.starts_with('/') {
                continue;
            }
            let path_item = resolver.resolve(raw_path_item, path_key).into_owned();
            let Some(path_obj) = path_item.as_object() else {
                continue;
            };

            let path_params =
                collect_parameters(&mut resolver, path_obj.get("parameters"), path_key);

            for &method in HTTP_METHODS {
                let Some(raw_op) = path_obj.get(method) else {
                    continue;
                };
                let context = format!("{} {}", method.to_ascii_uppercase(), path_key);
                let op = resolver.resolve(raw_op, &context).into_owned();
                let Some(op_obj) = op.as_object() else {
                    continue;
                };

                let op_params =
                    collect_parameters(&mut resolver, op_obj.get("parameters"), &context);
                let merged_params = merge_parameters(path_params.clone(), op_params);

                let tag = op_obj
                    .get("tags")
                    .and_then(Value::as_array)
                    .and_then(|tags| tags.first())
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("default")
                    .to_owned();

                if !encountered_tags.contains(&tag) {
                    encountered_tags.push(tag.clone());
                }

                grouped.entry(tag).or_default().push(OperationEntry {
                    method: method.to_ascii_uppercase(),
                    path: path_key.clone(),
                    operation: op,
                    parameters: merged_params,
                });
            }
        }
    }

    // Order tags: declared top-level tags first, then undeclared encounter order, with "default" last.
    let mut ordered_tags: Vec<String> = Vec::new();
    if let Some(top_tags) = spec.root.get("tags").and_then(Value::as_array) {
        for tag_obj in top_tags {
            if let Some(name) = tag_obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && name != "default"
                && grouped.contains_key(name)
                && !ordered_tags.iter().any(|t| t == name)
            {
                ordered_tags.push(name.to_owned());
            }
        }
    }
    for tag in encountered_tags {
        if tag != "default" && !ordered_tags.contains(&tag) {
            ordered_tags.push(tag);
        }
    }
    if grouped.contains_key("default") {
        ordered_tags.push("default".into());
    }

    let mut files = Vec::new();
    let mut used_slugs: HashSet<String> = HashSet::new();
    let mut total_endpoints = 0;

    for tag in ordered_tags {
        let Some(entries) = grouped.remove(&tag) else {
            continue;
        };
        let base_slug = slugify(&tag, "default");
        let slug = deduplicate_slug(&base_slug, &mut used_slugs);
        let file_path = options.target_folder.join(format!("{slug}.http"));
        let endpoint_count = entries.len();
        total_endpoints += endpoint_count;
        let contents = render_http_file(spec, &tag, &entries, &mut resolver);
        files.push(PlannedFile {
            path: file_path,
            contents,
            endpoint_count,
            is_env: false,
        });
    }

    if options.generate_env {
        let env_contents = render_env_file(spec, &options.env_path, &mut resolver);
        files.push(PlannedFile {
            path: options.env_path.clone(),
            contents: env_contents,
            endpoint_count: 0,
            is_env: true,
        });
    }

    Ok(ImportPlan {
        title: spec.title.clone(),
        version: spec.version.clone(),
        endpoint_count: total_endpoints,
        files,
        warnings: resolver.warnings,
    })
}

fn deduplicate_slug(base: &str, used: &mut HashSet<String>) -> String {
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

fn collect_parameters(
    resolver: &mut Resolver<'_>,
    raw: Option<&Value>,
    context: &str,
) -> Vec<Value> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .map(|item| resolver.resolve(item, context).into_owned())
        .filter(|v| v.is_object())
        .collect()
}

fn merge_parameters(mut base: Vec<Value>, overrides: Vec<Value>) -> Vec<Value> {
    for param in overrides {
        let key = param_identity(&param);
        if let Some(pos) = base
            .iter()
            .position(|existing| param_identity(existing) == key)
        {
            base[pos] = param;
        } else {
            base.push(param);
        }
    }
    base
}

fn param_identity(param: &Value) -> (String, String) {
    let name = param
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let loc = param
        .get("in")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    (name, loc)
}

fn render_http_file(
    spec: &OpenApiSpec,
    tag: &str,
    entries: &[OperationEntry],
    resolver: &mut Resolver<'_>,
) -> String {
    let mut file_vars: Vec<(String, String)> = Vec::new();
    let mut seen_vars: HashSet<String> = HashSet::new();
    let mut blocks: Vec<String> = Vec::with_capacity(entries.len());

    let mut declare_var = |name: String, value: String| {
        if seen_vars.insert(name.clone()) {
            file_vars.push((name, value));
        }
    };

    for entry in entries {
        let block = render_operation(spec, entry, resolver, &mut declare_var);
        blocks.push(block);
    }

    let mut out = String::new();
    let title = collapse_whitespace(&spec.title);
    let version = collapse_whitespace(&spec.version);
    let tag_display = collapse_whitespace(tag);
    if version.is_empty() {
        out.push_str(&format!("# Generated from {title} — Tag: {tag_display}\n"));
    } else {
        out.push_str(&format!(
            "# Generated from {title} ({version}) — Tag: {tag_display}\n"
        ));
    }

    if !file_vars.is_empty() {
        out.push('\n');
        for (name, value) in &file_vars {
            let safe_value = collapse_whitespace(value);
            out.push_str(&format!("@{name} = {safe_value}\n"));
        }
    }

    for block in blocks {
        out.push('\n');
        out.push_str(&block);
    }

    out
}

fn render_operation<F>(
    spec: &OpenApiSpec,
    entry: &OperationEntry,
    resolver: &mut Resolver<'_>,
    declare_var: &mut F,
) -> String
where
    F: FnMut(String, String),
{
    let op = entry.operation.as_object();
    let context = format!("{} {}", entry.method, entry.path);

    let summary = op
        .and_then(|o| o.get("summary"))
        .and_then(Value::as_str)
        .map(collapse_whitespace)
        .filter(|s| !s.is_empty());
    let operation_id = op
        .and_then(|o| o.get("operationId"))
        .and_then(Value::as_str)
        .map(collapse_whitespace)
        .filter(|s| !s.is_empty());
    let title = summary
        .clone()
        .or(operation_id)
        .unwrap_or_else(|| context.clone());

    let mut comments: Vec<String> = Vec::new();
    if op
        .and_then(|o| o.get("deprecated"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        comments.push("DEPRECATED".into());
    }

    if let Some(desc) = op
        .and_then(|o| o.get("description"))
        .and_then(Value::as_str)
        .map(collapse_whitespace)
        .filter(|s| !s.is_empty())
        && summary.as_deref() != Some(desc.as_str())
    {
        comments.push(truncate_chars(&desc, MAX_DESCRIPTION_CHARS));
    }

    // Security scheme resolution (before partitioning parameters so security schemes
    // take ownership of matching query/cookie/header names without duplicates).
    let auth = resolve_auth(spec, entry.operation.as_object(), resolver, &context);

    // Partition parameters by location.
    let mut path_param_examples: BTreeMap<String, String> = BTreeMap::new();
    let mut required_query: Vec<(String, String)> = Vec::new();
    let mut optional_query: Vec<(String, String)> = Vec::new();
    let mut header_params: Vec<(String, String)> = Vec::new();
    let mut cookie_params: Vec<(String, String)> = Vec::new();

    for param in &entry.parameters {
        let Some(name) = param.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(loc) = param.get("in").and_then(Value::as_str) else {
            continue;
        };
        let owned_by_auth = match (&auth, loc) {
            (Some(AuthKind::ApiKeyQuery(auth_name)), "query") => {
                collapse_whitespace(name) == collapse_whitespace(auth_name)
            }
            (Some(AuthKind::ApiKeyCookie(auth_name)), "cookie") => {
                collapse_whitespace(name) == collapse_whitespace(auth_name)
            }
            (Some(AuthKind::ApiKeyHeader(auth_name)), "header") => {
                collapse_whitespace(name).eq_ignore_ascii_case(&collapse_whitespace(auth_name))
            }
            (Some(AuthKind::Bearer | AuthKind::Basic), "header") => {
                collapse_whitespace(name).eq_ignore_ascii_case("authorization")
            }
            _ => false,
        };
        if owned_by_auth {
            continue;
        }
        let required = param
            .get("required")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let example = parameter_example(resolver, param, &context);

        match loc {
            "path" => {
                path_param_examples.insert(name.to_owned(), example);
            }
            "query" => {
                if required {
                    let var = sanitize_var_name(name);
                    declare_var(var.clone(), example);
                    required_query.push((name.to_owned(), format!("{{{{{var}}}}}")));
                } else {
                    optional_query.push((name.to_owned(), example));
                }
            }
            "header" => {
                let var = sanitize_var_name(name);
                declare_var(var.clone(), example);
                header_params.push((name.to_owned(), format!("{{{{{var}}}}}")));
            }
            "cookie" => {
                let var = sanitize_var_name(name);
                declare_var(var.clone(), example);
                cookie_params.push((name.to_owned(), format!("{{{{{var}}}}}")));
            }
            _ => {}
        }
    }

    if let Some(AuthKind::ApiKeyQuery(ref key_name)) = auth {
        required_query.push((key_name.clone(), "{{apiKey}}".into()));
    }

    // Build URL with {{baseUrl}} and {{pathParam}} substitutions.
    let rendered_path = replace_path_templates(&entry.path, &path_param_examples, declare_var);
    let url = format!("{{{{baseUrl}}}}{rendered_path}");

    // Required query parameters (active continuation lines).
    let query_lines: Vec<String> = required_query
        .iter()
        .enumerate()
        .map(|(idx, (name, value))| {
            let prefix = if idx == 0 { '?' } else { '&' };
            format!(
                "{prefix}{}={}",
                collapse_whitespace(name),
                collapse_whitespace(value)
            )
        })
        .collect();

    // Optional query parameters (commented continuation lines).
    let commented_query_lines: Vec<String> = optional_query
        .iter()
        .enumerate()
        .map(|(idx, (name, value))| {
            let prefix = if required_query.is_empty() && idx == 0 {
                '?'
            } else {
                '&'
            };
            format!(
                "{prefix}{}={}",
                collapse_whitespace(name),
                collapse_whitespace(value)
            )
        })
        .collect();

    // Prepare request body if present.
    let (content_type, body_text) = extract_request_body(op, resolver, &context);
    if let Some(body) = &body_text
        && body.contains("{{")
    {
        resolver.warn(format!(
            "Example body in {context} contains '{{{{' which Posterman treats as a variable placeholder"
        ));
    }

    // Collect deduplicated headers.
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut emitted_headers: HashSet<String> = HashSet::new();

    if let Some(accept) = extract_accept_header(op, resolver, &context) {
        headers.push(("Accept".into(), collapse_whitespace(&accept)));
        emitted_headers.insert("accept".into());
    }

    if let Some(ct) = &content_type {
        headers.push(("Content-Type".into(), collapse_whitespace(ct)));
        emitted_headers.insert("content-type".into());
    }

    match &auth {
        Some(AuthKind::Bearer) => {
            headers.push(("Authorization".into(), "Bearer {{token}}".into()));
            emitted_headers.insert("authorization".into());
        }
        Some(AuthKind::Basic) => {
            headers.push(("Authorization".into(), "Basic {{basicAuth}}".into()));
            emitted_headers.insert("authorization".into());
        }
        Some(AuthKind::ApiKeyHeader(name)) => {
            let name = collapse_whitespace(name);
            emitted_headers.insert(name.to_ascii_lowercase());
            headers.push((name, "{{apiKey}}".into()));
        }
        Some(AuthKind::ApiKeyCookie(name)) => {
            cookie_params.push((collapse_whitespace(name), "{{apiKey}}".into()));
        }
        Some(AuthKind::ApiKeyQuery(_)) | None => {}
    }

    for (name, value) in header_params {
        let name = collapse_whitespace(&name);
        let value = collapse_whitespace(&value);
        let lower = name.to_ascii_lowercase();
        if emitted_headers.contains(&lower) {
            continue;
        }
        emitted_headers.insert(lower);
        headers.push((name, value));
    }

    if !cookie_params.is_empty() {
        let cookie_val = cookie_params
            .iter()
            .map(|(k, v)| format!("{}={}", collapse_whitespace(k), collapse_whitespace(v)))
            .collect::<Vec<_>>()
            .join("; ");
        headers.push(("Cookie".into(), cookie_val));
    }

    let request = crate::parser::Request {
        method: entry.method.clone(),
        url,
        version: None,
        headers,
        body: body_text,
    };
    request.format_http_block(&crate::parser::HttpBlockFormat {
        title: Some(&title),
        comments: &comments,
        request_id: None,
        query_lines: &query_lines,
        commented_query_lines: &commented_query_lines,
        eol: "\n",
    })
}

fn replace_path_templates<F>(
    path: &str,
    examples: &BTreeMap<String, String>,
    declare_var: &mut F,
) -> String
where
    F: FnMut(String, String),
{
    let mut out = String::with_capacity(path.len());
    let mut rest = path;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(close) = after.find('}') {
            let raw_name = after[..close].trim();
            if raw_name.is_empty() {
                out.push_str("{}");
            } else {
                let var = sanitize_var_name(raw_name);
                let example = examples
                    .get(raw_name)
                    .cloned()
                    .unwrap_or_else(|| "example".into());
                declare_var(var.clone(), example);
                out.push_str("{{");
                out.push_str(&var);
                out.push_str("}}");
            }
            rest = &after[close + 1..];
        } else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn resolve_auth(
    spec: &OpenApiSpec,
    op: Option<&Map<String, Value>>,
    resolver: &mut Resolver<'_>,
    context: &str,
) -> Option<AuthKind> {
    let security = op
        .and_then(|o| o.get("security"))
        .or_else(|| spec.root.get("security"))
        .and_then(Value::as_array)?;

    // Explicit `security: []` disables auth. Otherwise inspect alternatives in order
    // so fallback schemes are used when an earlier alternative is unsupported or empty.
    let schemes = spec
        .root
        .get("components")
        .and_then(|c| c.get("securitySchemes"))
        .and_then(Value::as_object)?;

    for requirement in security {
        let Some(req_obj) = requirement.as_object() else {
            continue;
        };
        for scheme_name in req_obj.keys() {
            let Some(raw_scheme) = schemes.get(scheme_name) else {
                continue;
            };
            let scheme = resolver.resolve(raw_scheme, context);
            let Some(obj) = scheme.as_object() else {
                continue;
            };
            let scheme_type = obj.get("type").and_then(Value::as_str).unwrap_or_default();
            match scheme_type {
                "http" => {
                    let http_scheme = obj
                        .get("scheme")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    if http_scheme == "bearer" {
                        return Some(AuthKind::Bearer);
                    } else if http_scheme == "basic" {
                        return Some(AuthKind::Basic);
                    }
                }
                "apiKey" => {
                    let Some(name) = obj.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    match obj.get("in").and_then(Value::as_str) {
                        Some("header") => return Some(AuthKind::ApiKeyHeader(name.to_owned())),
                        Some("query") => return Some(AuthKind::ApiKeyQuery(name.to_owned())),
                        Some("cookie") => return Some(AuthKind::ApiKeyCookie(name.to_owned())),
                        _ => {}
                    }
                }
                "oauth2" | "openIdConnect" => return Some(AuthKind::Bearer),
                _ => {}
            }
        }
    }
    None
}

fn extract_accept_header(
    op: Option<&Map<String, Value>>,
    resolver: &mut Resolver<'_>,
    context: &str,
) -> Option<String> {
    let responses = op?.get("responses")?.as_object()?;
    // Prefer 2xx responses, then default/others.
    let mut ordered: Vec<&Value> = Vec::new();
    for (code, resp) in responses {
        if code.starts_with('2') {
            ordered.push(resp);
        }
    }
    for (code, resp) in responses {
        if !code.starts_with('2') {
            ordered.push(resp);
        }
    }

    for raw_resp in ordered {
        let resp = resolver.resolve(raw_resp, context);
        let Some(content) = resp.get("content").and_then(Value::as_object) else {
            continue;
        };
        if content.contains_key("application/json") {
            return Some("application/json".into());
        }
        if let Some(json_mt) = content.keys().find(|k| is_json_media_type(k)) {
            return Some(json_mt.clone());
        }
        for preferred in ["text/plain", "application/xml", "text/html"] {
            if content.contains_key(preferred) {
                return Some(preferred.into());
            }
        }
    }
    None
}

fn extract_request_body(
    op: Option<&Map<String, Value>>,
    resolver: &mut Resolver<'_>,
    context: &str,
) -> (Option<String>, Option<String>) {
    let Some(raw_body) = op.and_then(|o| o.get("requestBody")) else {
        return (None, None);
    };
    let body_obj = resolver.resolve(raw_body, context);
    let Some(content) = body_obj.get("content").and_then(Value::as_object) else {
        return (None, None);
    };
    if content.is_empty() {
        return (None, None);
    }

    let chosen_mt = pick_request_media_type(content);
    let Some(media_type_obj) = content.get(&chosen_mt) else {
        return (None, None);
    };

    if is_json_media_type(&chosen_mt) {
        let value = synthesize_media_value(resolver, media_type_obj, context)
            .unwrap_or_else(|| Value::Object(Map::new()));
        let pretty = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".into());
        return (Some(chosen_mt), Some(pretty));
    }

    if chosen_mt.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        let value = synthesize_media_value(resolver, media_type_obj, context);
        let form = match value {
            Some(Value::Object(map)) => map
                .iter()
                .map(|(k, v)| {
                    let s = match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    format!("{}={}", form_urlencode(k), form_urlencode(&s))
                })
                .collect::<Vec<_>>()
                .join("&"),
            Some(Value::String(s)) => s,
            Some(other) => other.to_string(),
            None => String::new(),
        };
        return (Some(chosen_mt), (!form.is_empty()).then_some(form));
    }

    if chosen_mt.eq_ignore_ascii_case("text/plain") {
        let value = synthesize_media_value(resolver, media_type_obj, context);
        let text = match value {
            Some(Value::String(s)) => s,
            Some(other) => other.to_string(),
            None => "text".into(),
        };
        return (Some(chosen_mt), Some(text));
    }

    if chosen_mt.eq_ignore_ascii_case("multipart/form-data") {
        resolver.warn(format!(
            "Media type 'multipart/form-data' in {context} requires manual body formatting"
        ));
        return (Some(chosen_mt), None);
    }

    let value = synthesize_media_value(resolver, media_type_obj, context);
    let rendered = value.map(|v| match v {
        Value::String(s) => s,
        other => serde_json::to_string_pretty(&other).unwrap_or_else(|_| other.to_string()),
    });
    if rendered.is_none() {
        resolver.warn(format!(
            "Unsupported request body media type '{chosen_mt}' in {context}"
        ));
    }
    (Some(chosen_mt), rendered)
}

fn pick_request_media_type(content: &Map<String, Value>) -> String {
    if content.contains_key("application/json") {
        return "application/json".into();
    }
    if let Some(mt) = content.keys().find(|k| is_json_media_type(k)) {
        return mt.clone();
    }
    for preferred in [
        "application/x-www-form-urlencoded",
        "text/plain",
        "multipart/form-data",
    ] {
        if let Some(key) = content.keys().find(|k| k.eq_ignore_ascii_case(preferred)) {
            return key.clone();
        }
    }
    content.keys().next().cloned().unwrap_or_default()
}

fn is_json_media_type(mt: &str) -> bool {
    let base = mt.split(';').next().unwrap_or(mt).trim();
    base.eq_ignore_ascii_case("application/json") || base.to_ascii_lowercase().ends_with("+json")
}

fn render_env_file(spec: &OpenApiSpec, env_path: &Path, resolver: &mut Resolver<'_>) -> String {
    let mut out = String::new();
    let title = collapse_whitespace(&spec.title);
    let version = collapse_whitespace(&spec.version);
    if version.is_empty() {
        out.push_str(&format!("# Generated from {title}\n"));
    } else {
        out.push_str(&format!("# Generated from {title} ({version})\n"));
    }

    let servers = spec
        .root
        .get("servers")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    if servers.is_empty() {
        out.push_str("# No servers defined in OpenAPI spec; update baseUrl\n");
        out.push_str("baseUrl=http://localhost:8080\n");
    } else {
        let (primary_url, extra_vars) = resolve_server_url(&servers[0], env_path, resolver, true);
        for (name, val) in extra_vars {
            out.push_str(&format!("{name}={val}\n"));
        }
        out.push_str(&format!("baseUrl={primary_url}\n"));

        if servers.len() > 1 {
            out.push_str("# Alternative servers:\n");
            for server in &servers[1..] {
                let (alt_url, _) = resolve_server_url(server, env_path, resolver, false);
                let desc = server
                    .get("description")
                    .and_then(Value::as_str)
                    .map(collapse_whitespace)
                    .filter(|s| !s.is_empty());
                if let Some(desc) = desc {
                    out.push_str(&format!("# baseUrl={alt_url} # {desc}\n"));
                } else {
                    out.push_str(&format!("# baseUrl={alt_url}\n"));
                }
            }
        }
    }

    out.push_str(
        "\n# Place secrets (such as token or apiKey) in workspace-root .env.local (gitignored).\n",
    );
    out
}

fn resolve_server_url(
    server: &Value,
    env_path: &Path,
    resolver: &mut Resolver<'_>,
    warn_on_relative: bool,
) -> (String, Vec<(String, String)>) {
    let raw_url = server
        .get("url")
        .and_then(Value::as_str)
        .map(collapse_whitespace)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/".into());
    let variables = server.get("variables").and_then(Value::as_object);

    let mut substituted = String::with_capacity(raw_url.len());
    let mut extra_vars: Vec<(String, String)> = Vec::new();
    let mut seen_extra: HashSet<String> = HashSet::new();

    let mut rest = raw_url.as_str();
    while let Some(open) = rest.find('{') {
        substituted.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(close) = after.find('}') {
            let var_name = after[..close].trim();
            let default_val = variables
                .and_then(|vars| vars.get(var_name))
                .and_then(|v| v.get("default"))
                .and_then(Value::as_str)
                .map(collapse_whitespace)
                .filter(|s| !s.is_empty());
            if let Some(default_val) = default_val {
                substituted.push_str(&default_val);
            } else {
                let sanitized = sanitize_var_name(var_name);
                if seen_extra.insert(sanitized.clone()) {
                    extra_vars.push((sanitized.clone(), String::new()));
                }
                substituted.push_str("{{");
                substituted.push_str(&sanitized);
                substituted.push_str("}}");
            }
            rest = &after[close + 1..];
        } else {
            substituted.push_str(&rest[open..]);
            rest = "";
            break;
        }
    }
    substituted.push_str(rest);

    let trimmed = substituted.trim_end_matches('/');
    let is_absolute = trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("{{");

    if is_absolute {
        (trimmed.to_owned(), extra_vars)
    } else {
        let normalized = if trimmed.is_empty() {
            "http://localhost:8080".to_owned()
        } else if trimmed.starts_with('/') {
            format!("http://localhost:8080{trimmed}")
        } else {
            format!("http://localhost:8080/{trimmed}")
        };
        if warn_on_relative {
            resolver.warn(format!(
                "Server URL '{raw_url}' is relative; prefixed with http://localhost:8080 in {}",
                env_path.display()
            ));
        }
        (normalized, extra_vars)
    }
}

fn form_urlencode(input: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            other => {
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    out
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_owned();
    }
    let mut out: String = input.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{env, openapi, parser};

    #[test]
    fn slugifies_and_handles_windows_reserved_names_and_collisions() {
        assert_eq!(slugify("Pet Store API!", "api"), "pet-store-api");
        assert_eq!(slugify("CON", "api"), "con-api");
        assert_eq!(slugify("nul", "api"), "nul-api");
        assert_eq!(slugify("COM1", "api"), "com1-api");
        assert_eq!(slugify("...", "default"), "default");

        let mut used = HashSet::new();
        assert_eq!(deduplicate_slug("user-admin", &mut used), "user-admin");
        assert_eq!(deduplicate_slug("user-admin", &mut used), "user-admin-2");
        assert_eq!(deduplicate_slug("User-Admin", &mut used), "User-Admin-3");
    }

    #[test]
    fn generates_valid_http_and_env_files_that_roundtrip_through_parser_and_env() {
        let yaml = r#"
openapi: 3.0.3
info:
  title: Petstore API
  version: 1.0.0
servers:
  - url: https://{env}.example.com/v1
    variables:
      env:
        default: api
  - url: http://localhost:8080/v1
    description: Local dev
tags:
  - name: Pets
  - name: Store
security:
  - bearerAuth: []
components:
  securitySchemes:
    bearerAuth:
      type: http
      scheme: bearer
    apiKeyAuth:
      type: apiKey
      in: header
      name: X-API-Key
  parameters:
    StatusParam:
      name: status
      in: query
      required: true
      schema:
        type: string
        enum: [available, pending]
  schemas:
    NewPet:
      type: object
      properties:
        id:
          type: integer
          readOnly: true
        name:
          type: string
          example: Mochi
paths:
  /pets:
    get:
      tags: [Pets]
      summary: List pets
      description: Returns all pets matching the filter.
      parameters:
        - $ref: '#/components/parameters/StatusParam'
        - name: limit
          in: query
          required: false
          schema:
            type: integer
            default: 20
      responses:
        '200':
          description: ok
          content:
            application/json:
              schema:
                type: array
    post:
      tags: [Pets]
      summary: Create pet
      requestBody:
        content:
          application/json:
            schema:
              $ref: '#/components/schemas/NewPet'
      responses:
        '201':
          description: created
  /pets/{petId}:
    parameters:
      - name: petId
        in: path
        required: true
        schema:
          type: integer
          example: 42
    delete:
      tags: [Pets]
      deprecated: true
      security:
        - apiKeyAuth: []
      responses:
        '204':
          description: deleted
  /health:
    get:
      summary: Health check
      security: []
      responses:
        '200':
          description: ok
"#;

        let spec = openapi::load_spec_str(yaml, Some("petstore"), false).unwrap();
        let options = openapi::default_options(&spec);
        let plan = openapi::plan_import(&spec, &options).unwrap();

        assert_eq!(plan.endpoint_count, 4);
        assert_eq!(plan.files.len(), 3); // pets.http, default.http, env/petstore-api.env

        let pets = &plan.files[0];
        assert_eq!(pets.path, Path::new("petstore-api/pets.http"));
        assert_eq!(pets.endpoint_count, 3);
        let blocks = parser::parse(&pets.contents);
        assert_eq!(blocks.len(), 3);
        for block in &blocks {
            assert!(
                block.request.is_ok(),
                "failed to parse: {:?}",
                block.request
            );
        }
        let vars = env::file_variables(&pets.contents).unwrap();
        assert_eq!(vars.get("status").map(String::as_str), Some("available"));
        assert_eq!(vars.get("petId").map(String::as_str), Some("42"));

        let list_req = blocks[0].request.as_ref().unwrap();
        assert_eq!(list_req.method, "GET");
        assert_eq!(list_req.url, "{{baseUrl}}/pets?status={{status}}");
        assert!(pets.contents.contains("# &limit=20"));
        assert!(
            list_req
                .headers
                .contains(&("Authorization".into(), "Bearer {{token}}".into()))
        );

        let create_req = blocks[1].request.as_ref().unwrap();
        assert_eq!(create_req.method, "POST");
        assert!(
            create_req
                .body
                .as_deref()
                .unwrap()
                .contains("\"name\": \"Mochi\"")
        );
        assert!(!create_req.body.as_deref().unwrap().contains("\"id\""));

        let delete_req = blocks[2].request.as_ref().unwrap();
        assert_eq!(delete_req.method, "DELETE");
        assert_eq!(delete_req.url, "{{baseUrl}}/pets/{{petId}}");
        assert!(
            delete_req
                .headers
                .contains(&("X-API-Key".into(), "{{apiKey}}".into()))
        );
        assert!(pets.contents.contains("# DEPRECATED"));

        let default_file = &plan.files[1];
        assert_eq!(default_file.path, Path::new("petstore-api/default.http"));
        let default_blocks = parser::parse(&default_file.contents);
        assert_eq!(default_blocks.len(), 1);
        let health_req = default_blocks[0].request.as_ref().unwrap();
        assert!(
            !health_req
                .headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("authorization")),
            "security: [] should omit Authorization header"
        );

        let env_file = &plan.files[2];
        assert!(env_file.is_env);
        assert_eq!(env_file.path, Path::new("env/petstore-api.env"));
        let parsed_env = env::parse_env(&env_file.contents).unwrap();
        assert_eq!(
            parsed_env.get("baseUrl").map(String::as_str),
            Some("https://api.example.com/v1")
        );
        assert!(
            env_file
                .contents
                .contains("# baseUrl=http://localhost:8080/v1 # Local dev")
        );
    }

    #[test]
    fn relative_server_url_and_interpolation_hazard_emit_warnings() {
        let json = r#"{
            "openapi": "3.1.0",
            "info": { "title": "Hazard", "version": "1.0" },
            "servers": [{ "url": "/api/v1" }],
            "paths": {
                "/templates": {
                    "post": {
                        "requestBody": {
                            "content": {
                                "application/json": {
                                    "example": { "greeting": "Hello {{name}}" }
                                }
                            }
                        },
                        "responses": { "200": { "description": "ok" } }
                    }
                }
            }
        }"#;
        let spec = openapi::load_spec_str(json, None, true).unwrap();
        let options = openapi::default_options(&spec);
        let plan = openapi::plan_import(&spec, &options).unwrap();
        let env_file = plan.files.iter().find(|f| f.is_env).unwrap();
        let parsed = env::parse_env(&env_file.contents).unwrap();
        assert_eq!(parsed["baseUrl"], "http://localhost:8080/api/v1");
        assert!(plan.warnings.iter().any(|w| w.contains("relative")));
        assert!(plan.warnings.iter().any(|w| w.contains("{{")));
    }

    #[test]
    fn form_urlencoded_cookie_and_header_params_render_cleanly() {
        let yaml = r#"
openapi: 3.0.3
info:
  title: Forms
  version: 1.0
paths:
  /login:
    post:
      parameters:
        - name: X-Trace
          in: header
          schema:
            type: string
            example: trace-1
        - name: session_id
          in: cookie
          schema:
            type: string
            example: abc
      requestBody:
        content:
          application/x-www-form-urlencoded:
            schema:
              type: object
              properties:
                username:
                  type: string
                  example: alice
                password:
                  type: string
                  example: secret
      responses:
        '200':
          description: ok
"#;
        let spec = openapi::load_spec_str(yaml, None, false).unwrap();
        let plan = openapi::plan_import(&spec, &openapi::default_options(&spec)).unwrap();
        let http = &plan.files[0];
        let blocks = parser::parse(&http.contents);
        let req = blocks[0].request.as_ref().unwrap();
        assert!(
            req.headers
                .contains(&("X-Trace".into(), "{{X-Trace}}".into()))
        );
        assert!(
            req.headers
                .contains(&("Cookie".into(), "session_id={{session_id}}".into()))
        );
        assert!(req.headers.contains(&(
            "Content-Type".into(),
            "application/x-www-form-urlencoded".into()
        )));
        assert_eq!(
            req.body.as_deref(),
            Some("username=alice&password=secret\n")
        );
    }

    #[test]
    fn sanitizes_multiline_metadata_and_urlencodes_form_bodies() {
        let yaml = r#"
openapi: 3.0.3
info:
  title: "My\nInjected API"
  version: "1.0\nbeta"
servers:
  - url: "https://api.example.com/{stage}"
    variables:
      stage:
        default: "v1\nEXTRA=bad"
paths:
  /submit:
    post:
      tags: ["Auth\nHeader: evil"]
      requestBody:
        content:
          application/x-www-form-urlencoded:
            schema:
              type: object
              properties:
                note:
                  type: string
                  example: "a&b=c d"
      responses:
        '200':
          description: ok
"#;
        let spec = openapi::load_spec_str(yaml, None, false).unwrap();
        let plan = openapi::plan_import(&spec, &openapi::default_options(&spec)).unwrap();
        let http = plan.files.iter().find(|f| !f.is_env).unwrap();
        let env_file = plan.files.iter().find(|f| f.is_env).unwrap();

        // No injected extra header/env lines from multiline metadata.
        assert!(!http.contents.contains("\nHeader: evil"));
        assert!(!env_file.contents.contains("\nEXTRA=bad"));
        let env_vars = env::parse_env(&env_file.contents).unwrap();
        assert!(env_vars.contains_key("baseUrl"));

        // Form body values are percent-encoded.
        let blocks = parser::parse(&http.contents);
        let req = blocks[0].request.as_ref().unwrap();
        assert_eq!(req.body.as_deref(), Some("note=a%26b%3Dc+d\n"));
    }

    #[test]
    fn deduplicates_security_query_cookie_params_and_falls_back_to_later_security_alternatives() {
        let yaml = r#"
openapi: 3.1.0
info:
  title: Auth Edge Cases
  version: 1.0.0
components:
  securitySchemes:
    mtls:
      type: mutualTLS
    apiKeyQuery:
      type: apiKey
      in: query
      name: api_key
    apiKeyCookie:
      type: apiKey
      in: cookie
      name: sid
    bearerAuth:
      type: http
      scheme: bearer
paths:
  /query-auth:
    get:
      summary: Query auth fallback
      security:
        - mtls: []
        - apiKeyQuery: []
      parameters:
        - name: api_key
          in: query
          required: true
          schema:
            type: string
            example: manual-key
        - name: page
          in: query
          required: true
          schema:
            type: integer
            example: 1
      responses:
        '200':
          description: ok
  /cookie-auth:
    get:
      summary: Cookie auth dedup
      security:
        - apiKeyCookie: []
      parameters:
        - name: sid
          in: cookie
          schema:
            type: string
            example: manual-sid
        - name: theme
          in: cookie
          schema:
            type: string
            example: dark
      responses:
        '200':
          description: ok
  /optional-bearer:
    get:
      summary: Optional bearer fallback
      security:
        - {}
        - bearerAuth: []
      responses:
        '200':
          description: ok
"#;
        let spec = openapi::load_spec_str(yaml, None, false).unwrap();
        let plan = openapi::plan_import(&spec, &openapi::default_options(&spec)).unwrap();
        let http = plan.files.iter().find(|f| !f.is_env).unwrap();
        let blocks = parser::parse(&http.contents);
        assert_eq!(blocks.len(), 3);

        // Fallback past unsupported `mutualTLS` to `apiKeyQuery`, without duplicating `api_key`.
        let q_req = blocks[0].request.as_ref().unwrap();
        assert_eq!(
            q_req.url,
            "{{baseUrl}}/query-auth?page={{page}}&api_key={{apiKey}}"
        );
        assert_eq!(q_req.url.matches("api_key=").count(), 1);
        let file_vars = env::file_variables(&http.contents).unwrap();
        assert!(!file_vars.contains_key("api_key"));
        assert!(!file_vars.contains_key("sid"));

        // Cookie param matching `apiKeyCookie` is not duplicated.
        let c_req = blocks[1].request.as_ref().unwrap();
        let cookie_header = c_req
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
            .map(|(_, v)| v.as_str())
            .unwrap();
        assert_eq!(cookie_header, "theme={{theme}}; sid={{apiKey}}");

        // Fallback past empty `{}` security alternative picks `bearerAuth`.
        let b_req = blocks[2].request.as_ref().unwrap();
        assert!(
            b_req
                .headers
                .contains(&("Authorization".into(), "Bearer {{token}}".into()))
        );
    }
}
