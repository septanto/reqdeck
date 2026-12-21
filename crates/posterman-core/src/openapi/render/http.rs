use super::{AuthKind, OperationEntry, collapse_whitespace, truncate_chars};
use crate::openapi::{
    OpenApiSpec,
    resolve::Resolver,
    sanitize_var_name,
    schema::{
        MAX_SCHEMA_DEPTH, SchemaBudget, parameter_example, synthesize_media_value,
        synthesize_schema_with_budget,
    },
    slugify,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};

const MAX_DESCRIPTION_CHARS: usize = 200;

pub(super) fn collect_parameters(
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

pub(super) fn merge_parameters(mut base: Vec<Value>, overrides: Vec<Value>) -> Vec<Value> {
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

pub(super) fn render_http_file(
    spec: &OpenApiSpec,
    tag: &str,
    entries: &[OperationEntry],
    resolver: &mut Resolver<'_>,
) -> String {
    let mut file_vars: Vec<(String, String)> = Vec::new();
    let mut seen_vars: HashSet<String> = HashSet::new();
    let mut blocks: Vec<String> = Vec::with_capacity(entries.len());

    let mut declare_var = |name: String, value: String| {
        if matches!(name.as_str(), "baseUrl" | "token" | "basicAuth" | "apiKey") {
            return;
        }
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
            if safe_value.contains("{{") {
                resolver.warn(format!(
                    "Variable '@{name}' in tag '{tag_display}' contains '{{{{' which Posterman treats as a variable placeholder"
                ));
            }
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
    let clean_path = collapse_whitespace(&entry.path).replace(' ', "%20");
    let rendered_path = replace_path_templates(&clean_path, &path_param_examples, declare_var);
    let url = format!("{{{{baseUrl}}}}{rendered_path}");

    // Required query parameters (active continuation lines).
    let query_lines: Vec<String> = required_query
        .iter()
        .enumerate()
        .map(|(idx, (name, value))| {
            let prefix = if idx == 0 { '?' } else { '&' };
            let encoded_name = query_urlencode(&collapse_whitespace(name));
            let clean_val = collapse_whitespace(value);
            let encoded_val = if clean_val.starts_with("{{") && clean_val.ends_with("}}") {
                clean_val
            } else {
                query_urlencode(&clean_val)
            };
            format!("{prefix}{encoded_name}={encoded_val}")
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
            let encoded_name = query_urlencode(&collapse_whitespace(name));
            let clean_val = collapse_whitespace(value);
            let encoded_val = if clean_val.starts_with("{{") && clean_val.ends_with("}}") {
                clean_val
            } else {
                query_urlencode(&clean_val)
            };
            format!("{prefix}{encoded_name}={encoded_val}")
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
            if let Some(err) = crate::parser::validate_header_name(&name) {
                resolver.warn(format!(
                    "Skipped invalid API key header name '{name}' in {context}: {err}"
                ));
            } else {
                emitted_headers.insert(name.to_ascii_lowercase());
                headers.push((name, "{{apiKey}}".into()));
            }
        }
        Some(AuthKind::ApiKeyCookie(name)) => {
            cookie_params.push((collapse_whitespace(name), "{{apiKey}}".into()));
        }
        Some(AuthKind::ApiKeyQuery(_)) | None => {}
    }

    for (name, value) in header_params {
        let name = collapse_whitespace(&name);
        let value = collapse_whitespace(&value);
        if let Some(err) = crate::parser::validate_header_name(&name) {
            resolver.warn(format!(
                "Skipped invalid header parameter '{name}' in {context}: {err}"
            ));
            continue;
        }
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
            Some(Value::String(s)) => {
                escape_http_separators(resolver, &s, "Example form-urlencoded body", context)
            }
            Some(other) => escape_http_separators(
                resolver,
                &other.to_string(),
                "Example form-urlencoded body",
                context,
            ),
            None => String::new(),
        };
        return (Some(chosen_mt), (!form.is_empty()).then_some(form));
    }

    if chosen_mt.eq_ignore_ascii_case("text/plain") {
        let value = synthesize_media_value(resolver, media_type_obj, context);
        let raw_text = match value {
            Some(Value::String(s)) => s,
            Some(other) => other.to_string(),
            None => "text".into(),
        };
        let sanitized =
            escape_http_separators(resolver, &raw_text, "Example text/plain body", context);
        return (Some(chosen_mt), Some(sanitized));
    }

    if chosen_mt.eq_ignore_ascii_case("multipart/form-data") {
        return render_multipart_request_body(resolver, media_type_obj, context);
    }

    if chosen_mt.eq_ignore_ascii_case("application/octet-stream")
        || media_type_is_binary(resolver, media_type_obj, context)
    {
        resolver.warn(format!(
            "Replace placeholder file path in {context}: ./payload.bin"
        ));
        return (Some(chosen_mt), Some("< ./payload.bin".into()));
    }

    let value = synthesize_media_value(resolver, media_type_obj, context);
    let rendered = value.map(|v| match v {
        Value::String(s) => {
            escape_http_separators(resolver, &s, &format!("Example {chosen_mt} body"), context)
        }
        other => serde_json::to_string_pretty(&other).unwrap_or_else(|_| other.to_string()),
    });
    if rendered.is_none() {
        resolver.warn(format!(
            "Unsupported request body media type '{chosen_mt}' in {context}"
        ));
    }
    (Some(chosen_mt), rendered)
}

fn escape_http_separators(
    resolver: &mut Resolver<'_>,
    raw_text: &str,
    label: &str,
    context: &str,
) -> String {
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
    if had_separator {
        resolver.warn(format!(
            "{label} in {context} contained a '###' line that was escaped to avoid splitting the .http block"
        ));
    }
    sanitized.join("\n")
}

fn schema_is_binary(resolver: &mut Resolver<'_>, raw_schema: &Value, context: &str) -> bool {
    let mut visited = Vec::new();
    schema_is_binary_inner(resolver, raw_schema, 0, &mut visited, context)
}

fn schema_is_binary_inner(
    resolver: &mut Resolver<'_>,
    raw_schema: &Value,
    depth: usize,
    visited: &mut Vec<String>,
    context: &str,
) -> bool {
    if depth >= MAX_SCHEMA_DEPTH {
        return false;
    }
    if let Some(ref_str) = raw_schema.get("$ref").and_then(Value::as_str) {
        if visited.iter().any(|s| s == ref_str) {
            return false;
        }
        let Some(resolved) = resolver.resolve_one(raw_schema, visited, context) else {
            return false;
        };
        visited.push(ref_str.to_owned());
        let out = schema_is_binary_inner(resolver, &resolved, depth, visited, context);
        visited.pop();
        return out;
    }
    let Some(obj) = raw_schema.as_object() else {
        return false;
    };
    if obj
        .get("format")
        .and_then(Value::as_str)
        .is_some_and(|fmt| fmt.eq_ignore_ascii_case("binary"))
    {
        return true;
    }
    if obj.get("contentMediaType").is_some() {
        return true;
    }
    if obj.get("type").and_then(Value::as_str) == Some("array")
        && let Some(items) = obj.get("items")
    {
        return schema_is_binary_inner(resolver, items, depth + 1, visited, context);
    }
    false
}

fn media_type_is_binary(
    resolver: &mut Resolver<'_>,
    media_type_obj: &Value,
    context: &str,
) -> bool {
    media_type_obj
        .get("schema")
        .is_some_and(|schema| schema_is_binary(resolver, schema, context))
}

fn render_multipart_request_body(
    resolver: &mut Resolver<'_>,
    media_type_obj: &Value,
    context: &str,
) -> (Option<String>, Option<String>) {
    let mut rendered_parts: Vec<String> = Vec::new();
    let mut placeholders: Vec<String> = Vec::new();

    if let Some(raw_schema) = media_type_obj.get("schema") {
        let schema = resolver.resolve(raw_schema, context).into_owned();
        if let Some(props) = schema.get("properties").and_then(Value::as_object) {
            let mut budget = SchemaBudget::for_body();
            for (prop_name, raw_prop_schema) in props {
                let prop_schema = resolver.resolve(raw_prop_schema, context).into_owned();
                if prop_schema
                    .get("readOnly")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    continue;
                }
                let escaped_name = collapse_whitespace(prop_name)
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"");
                if schema_is_binary(resolver, &prop_schema, context) {
                    let filename = format!("{}.bin", slugify(prop_name, "file"));
                    let rel = format!("./{filename}");
                    rendered_parts.push(format!(
                        "Content-Disposition: form-data; name=\"{escaped_name}\"; filename=\"{filename}\"\n\
                         Content-Type: application/octet-stream\n\n\
                         < {rel}\n"
                    ));
                    placeholders.push(rel);
                } else {
                    let value = synthesize_schema_with_budget(
                        resolver,
                        &prop_schema,
                        true,
                        context,
                        &mut budget,
                    );
                    match value {
                        Value::Object(_) | Value::Array(_) => {
                            let pretty = serde_json::to_string_pretty(&value)
                                .unwrap_or_else(|_| "{}".into());
                            rendered_parts.push(format!(
                                "Content-Disposition: form-data; name=\"{escaped_name}\"\n\
                                 Content-Type: application/json\n\n\
                                 {pretty}\n"
                            ));
                        }
                        Value::String(s) => {
                            let label = format!("Example multipart part '{escaped_name}'");
                            let sanitized = escape_http_separators(resolver, &s, &label, context);
                            rendered_parts.push(format!(
                                "Content-Disposition: form-data; name=\"{escaped_name}\"\n\n\
                                 {sanitized}\n",
                            ));
                        }
                        other => {
                            rendered_parts.push(format!(
                                "Content-Disposition: form-data; name=\"{escaped_name}\"\n\n\
                                 {other}\n"
                            ));
                        }
                    }
                }
            }
        }
    }

    if rendered_parts.is_empty() {
        rendered_parts.push(
            "Content-Disposition: form-data; name=\"file\"; filename=\"file.bin\"\n\
             Content-Type: application/octet-stream\n\n\
             < ./file.bin\n"
                .into(),
        );
        placeholders.push("./file.bin".into());
    }

    // Pick a boundary that does not appear anywhere inside the rendered parts so
    // example values can never inject a fake boundary line.
    let mut boundary = String::from("PostermanBoundary");
    let mut suffix = 1usize;
    while rendered_parts.iter().any(|part| part.contains(&boundary)) {
        boundary = format!("PostermanBoundary{suffix}");
        suffix += 1;
    }

    let mut body = String::new();
    for part in &rendered_parts {
        body.push_str(&format!("--{boundary}\n"));
        body.push_str(part);
    }
    body.push_str(&format!("--{boundary}--"));
    if !placeholders.is_empty() {
        resolver.warn(format!(
            "Replace placeholder file path(s) in {context}: {}",
            placeholders.join(", ")
        ));
    }

    (
        Some(format!("multipart/form-data; boundary={boundary}")),
        Some(body),
    )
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
        "application/octet-stream",
    ] {
        if let Some(key) = content.keys().find(|k| k.eq_ignore_ascii_case(preferred)) {
            return key.clone();
        }
    }
    content.keys().next().cloned().unwrap_or_default()
}

fn is_json_media_type(mt: &str) -> bool {
    crate::response_format::content_type_format(mt)
        == Some(crate::response_format::ResponseFormat::Json)
}

/// Bytes left unencoded by `application/x-www-form-urlencoded` (space is then replaced with `+`).
const FORM_ENCODE_SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~')
    .remove(b' ');

/// Bytes left unencoded in URL query parameter names and values.
const QUERY_ENCODE_SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn query_urlencode(input: &str) -> String {
    percent_encoding::utf8_percent_encode(input, QUERY_ENCODE_SET).to_string()
}

fn form_urlencode(input: &str) -> String {
    percent_encoding::utf8_percent_encode(input, FORM_ENCODE_SET)
        .to_string()
        .replace(' ', "+")
}
