use super::super::parse::{
    ApiKeyLocation, PostmanAuth, PostmanBody, PostmanFormParam, PostmanRequestItem, PostmanUrl,
};
use crate::{
    body::MultipartPartContent,
    env,
    importer::{
        POSTMAN_FORM_ENCODE_SET, RFC3986_UNRESERVED_ENCODE_SET, RenderedMultipartPart,
        collapse_whitespace, escape_disposition_param, render_multipart_parts, sanitize_var_name,
        slugify, truncate_chars,
    },
    parser::{self, HttpBlockFormat, Request},
};
use base64::Engine as _;
use percent_encoding::{AsciiSet, utf8_percent_encode};
use serde_json::{Map, Value};

const MAX_DESCRIPTION_CHARS: usize = 200;
const QUERY_ENCODE_SET: &AsciiSet = RFC3986_UNRESERVED_ENCODE_SET;
const FORM_ENCODE_SET: &AsciiSet = POSTMAN_FORM_ENCODE_SET;

pub(super) fn render_request_block<F>(
    item: &PostmanRequestItem,
    request_id: Option<&str>,
    inherited_auth: Option<&PostmanAuth>,
    blank_secrets: bool,
    declare_var: &mut F,
    warnings: &mut Vec<String>,
) -> String
where
    F: FnMut(String, String),
{
    let req = &item.request;
    let title = collapse_whitespace(&item.name);
    let context = format!("{} ({})", title, req.method);

    let mut comments = Vec::new();
    let description = req.description.as_deref().or(item.description.as_deref());
    if let Some(desc) = description {
        let collapsed = collapse_whitespace(desc);
        if !collapsed.is_empty() && collapsed != title {
            comments.push(truncate_chars(&collapsed, MAX_DESCRIPTION_CHARS));
        }
    }

    // Resolve effective auth (request overrides inherited; NoAuth disables inheritance).
    let effective_auth = match req.auth.as_ref().or(inherited_auth) {
        Some(PostmanAuth::NoAuth) | None => None,
        other => other,
    };

    let has_explicit_auth_header = req
        .headers
        .iter()
        .any(|h| h.enabled && h.key.trim().eq_ignore_ascii_case("authorization"));

    let mut auth_header: Option<(String, String)> = None;
    let mut auth_query: Option<(String, String)> = None;

    if let Some(auth) = effective_auth {
        match auth {
            PostmanAuth::NoAuth => {}
            PostmanAuth::Bearer { token } => {
                if !has_explicit_auth_header {
                    let val = sanitize_secret_value(
                        token,
                        "{{token}}",
                        blank_secrets,
                        "Bearer token",
                        &context,
                        warnings,
                    );
                    auth_header = Some(("Authorization".into(), format!("Bearer {val}")));
                }
            }
            PostmanAuth::Basic { username, password } => {
                if !has_explicit_auth_header {
                    let safe_user = collapse_whitespace(username);
                    let safe_pass = collapse_whitespace(password);
                    let pass_is_placeholder = safe_pass.contains("{{");
                    let has_placeholder = safe_user.contains("{{") || pass_is_placeholder;
                    if blank_secrets
                        || has_placeholder
                        || (safe_user.is_empty() && safe_pass.is_empty())
                    {
                        let redact_pass =
                            blank_secrets && !safe_pass.is_empty() && !pass_is_placeholder;
                        if redact_pass {
                            warnings.push(format!(
                                "Hardcoded Basic auth credentials in {context} were replaced with {{{{basicAuth}}}}"
                            ));
                        }
                        auth_header = Some(("Authorization".into(), "Basic {{basicAuth}}".into()));
                        if has_placeholder {
                            let comment_pass = if redact_pass {
                                "<redacted>"
                            } else {
                                safe_pass.as_str()
                            };
                            comments
                                .push(format!("Basic auth (base64 of {safe_user}:{comment_pass})"));
                        }
                    } else {
                        let encoded = base64::engine::general_purpose::STANDARD
                            .encode(format!("{username}:{password}"));
                        auth_header = Some(("Authorization".into(), format!("Basic {encoded}")));
                    }
                }
            }
            PostmanAuth::ApiKey {
                key,
                value,
                location,
            } => {
                let val = sanitize_secret_value(
                    value,
                    "{{apiKey}}",
                    blank_secrets,
                    &format!("API key '{key}'"),
                    &context,
                    warnings,
                );
                match location {
                    ApiKeyLocation::Header => {
                        let already_present = req
                            .headers
                            .iter()
                            .any(|h| h.enabled && h.key.trim().eq_ignore_ascii_case(key.trim()));
                        if !already_present {
                            auth_header = Some((collapse_whitespace(key), val));
                        }
                    }
                    ApiKeyLocation::Query => {
                        auth_query = Some((key.clone(), val));
                    }
                }
            }
            PostmanAuth::Unsupported(kind) => {
                warnings.push(format!(
                    "Auth type '{kind}' in {context} is not automatically converted; configure manually"
                ));
                comments.push(format!("Auth: {kind} (configure manually)"));
            }
        }
    }

    // Build URL and query continuation lines.
    let (base_url, active_query_lines, commented_query_lines) = render_url_and_query(
        &req.url,
        auth_query.as_ref(),
        blank_secrets,
        &context,
        declare_var,
        warnings,
    );

    // Prepare body first so we know if we need to infer a Content-Type header (and boundary).
    let (inferred_ct, body_text) = render_body(req.body.as_ref(), &context, warnings);

    // Validate and collect headers.
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut commented_headers: Vec<(String, String)> = Vec::new();
    if let Some((k, v)) = auth_header {
        if parser::validate_header_name(&k).is_none() {
            headers.push((k, v));
        } else {
            warnings.push(format!(
                "Skipped invalid auth header name '{k}' in {context}"
            ));
        }
    }

    let has_content_type = req
        .headers
        .iter()
        .any(|h| h.enabled && h.key.trim().eq_ignore_ascii_case("content-type"));

    for header in &req.headers {
        let key = collapse_whitespace(&header.key);
        if key.is_empty() {
            continue;
        }
        let val = collapse_whitespace(&header.value);
        if header.enabled {
            if parser::validate_header_name(&key).is_none() {
                headers.push((key, val));
            } else {
                warnings.push(format!("Skipped invalid header name '{key}' in {context}"));
            }
        } else {
            commented_headers.push((key, val));
        }
    }

    if !has_content_type && let Some(ct) = inferred_ct {
        headers.push(("Content-Type".into(), ct));
    }

    let request = Request {
        method: req.method.clone(),
        url: base_url,
        version: None,
        headers,
        body: body_text,
    };
    request.format_http_block(&HttpBlockFormat {
        title: Some(&title),
        comments: &comments,
        request_id,
        query_lines: &active_query_lines,
        commented_query_lines: &commented_query_lines,
        commented_headers: &commented_headers,
        eol: "\n",
    })
}

fn sanitize_secret_value(
    raw: &str,
    placeholder: &str,
    blank_secrets: bool,
    label: &str,
    context: &str,
    warnings: &mut Vec<String>,
) -> String {
    let trimmed = collapse_whitespace(raw);
    if trimmed.is_empty() {
        return placeholder.to_owned();
    }
    if trimmed.contains("{{") {
        return trimmed;
    }
    if blank_secrets {
        warnings.push(format!(
            "Hardcoded {label} in {context} was replaced with {placeholder}"
        ));
        placeholder.to_owned()
    } else {
        trimmed
    }
}

fn render_url_and_query<F>(
    url: &PostmanUrl,
    auth_query: Option<&(String, String)>,
    blank_secrets: bool,
    context: &str,
    declare_var: &mut F,
    warnings: &mut Vec<String>,
) -> (String, Vec<String>, Vec<String>)
where
    F: FnMut(String, String),
{
    let has_structured_query = !url.query.is_empty() || auth_query.is_some();

    let mut base = if !url.raw.trim().is_empty() {
        let raw = collapse_whitespace(&url.raw);
        if !url.query.is_empty() {
            strip_query_from_url(&raw).to_owned()
        } else {
            raw
        }
    } else {
        reconstruct_base_url(url)
    };

    if base.is_empty() {
        warnings.push(format!(
            "Request {context} had an empty URL; defaulted to {{{{baseUrl}}}}"
        ));
        base = "{{baseUrl}}".into();
    }

    // Replace Postman `:param` path variables with `{{param}}` and declare `@param = value`.
    if !url.variables.is_empty() {
        for var in &url.variables {
            let var_name = sanitize_var_name(&var.key);
            let replaced =
                replace_colon_path_param(&base, &var.key, &format!("{{{{{var_name}}}}}"));
            if replaced != base {
                base = replaced;
                let is_secret = var.is_secret || env::is_secret_name(&var_name);
                if !var.value.is_empty()
                    && !(blank_secrets && is_secret && !var.value.contains("{{"))
                {
                    declare_var(var_name, var.value.clone());
                } else {
                    declare_var(var_name, "example".into());
                }
            }
        }
    }

    let mut active_query_lines = Vec::new();
    let mut commented_query_lines = Vec::new();
    if has_structured_query {
        let mut first_enabled = !base.contains('?');
        for param in &url.query {
            let key = collapse_whitespace(&param.key);
            if key.is_empty() {
                continue;
            }
            if param.enabled {
                let prefix = if first_enabled { '?' } else { '&' };
                first_enabled = false;
                active_query_lines.push(format_query_line(prefix, &key, &param.value));
            } else {
                let prefix = if first_enabled { '?' } else { '&' };
                commented_query_lines.push(format_query_line(prefix, &key, &param.value));
            }
        }
        if let Some((key, val)) = auth_query {
            let prefix = if first_enabled { '?' } else { '&' };
            active_query_lines.push(format_query_line(prefix, key, val));
        }
    }

    (base, active_query_lines, commented_query_lines)
}

fn strip_query_from_url(raw: &str) -> &str {
    // Find first '?' outside `{{...}}` placeholders.
    let bytes = raw.as_bytes();
    let mut i = 0;
    let mut in_var = false;
    while i < bytes.len() {
        if !in_var && i + 1 < bytes.len() && bytes[i] == b'{' && bytes[i + 1] == b'{' {
            in_var = true;
            i += 2;
            continue;
        }
        if in_var && i + 1 < bytes.len() && bytes[i] == b'}' && bytes[i + 1] == b'}' {
            in_var = false;
            i += 2;
            continue;
        }
        if !in_var && bytes[i] == b'?' {
            return &raw[..i];
        }
        i += 1;
    }
    raw
}

fn reconstruct_base_url(url: &PostmanUrl) -> String {
    let mut out = String::new();
    if let Some(proto) = &url.protocol {
        out.push_str(proto);
        out.push_str("://");
    }
    if !url.host.is_empty() {
        out.push_str(&url.host.join("."));
    }
    if let Some(port) = &url.port {
        out.push(':');
        out.push_str(port);
    }
    if !url.path.is_empty() {
        let joined = url.path.join("/");
        if !out.is_empty() && !out.ends_with('/') && !joined.starts_with('/') {
            out.push('/');
        }
        out.push_str(&joined);
    }
    if let Some(hash) = url.hash.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push('#');
        out.push_str(hash);
    }
    out
}

/// Replace `/:<key>` path segments with `replacement` without clobbering port numbers or longer names.
fn replace_colon_path_param(url: &str, key: &str, replacement: &str) -> String {
    let needle = format!("/:{key}");
    let mut out = String::with_capacity(url.len());
    let mut rest = url;
    while let Some(idx) = rest.find(&needle) {
        let after = idx + needle.len();
        let boundary_ok = rest[after..]
            .chars()
            .next()
            .is_none_or(|ch| matches!(ch, '/' | '?' | '#'));
        if boundary_ok {
            out.push_str(&rest[..idx]);
            out.push('/');
            out.push_str(replacement);
            rest = &rest[after..];
        } else {
            out.push_str(&rest[..after]);
            rest = &rest[after..];
        }
    }
    out.push_str(rest);
    out
}

fn format_query_line(prefix: char, name: &str, value: &str) -> String {
    let encoded_name = encode_preserving_vars(&collapse_whitespace(name), QUERY_ENCODE_SET);
    let encoded_val = encode_preserving_vars(&collapse_whitespace(value), QUERY_ENCODE_SET);
    format!("{prefix}{encoded_name}={encoded_val}")
}

/// Percent-encode `input` using `set` while leaving `{{...}}` placeholders intact.
fn encode_preserving_vars(input: &str, set: &'static AsciiSet) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("{{") {
        let before = &rest[..start];
        out.extend(utf8_percent_encode(before, set));
        let after_open = &rest[start + 2..];
        if let Some(end) = after_open.find("}}") {
            out.push_str(&rest[start..start + 2 + end + 2]);
            rest = &after_open[end + 2..];
        } else {
            out.extend(utf8_percent_encode(&rest[start..], set));
            return out;
        }
    }
    out.extend(utf8_percent_encode(rest, set));
    out
}

fn render_body(
    body: Option<&PostmanBody>,
    context: &str,
    warnings: &mut Vec<String>,
) -> (Option<String>, Option<String>) {
    let Some(body) = body else {
        return (None, None);
    };
    match body {
        PostmanBody::Raw { content, language } => {
            let ct = match language.as_deref() {
                Some("json") => Some("application/json".into()),
                Some("xml") => Some("application/xml".into()),
                Some("html") => Some("text/html".into()),
                Some("javascript") => Some("application/javascript".into()),
                Some("text") => Some("text/plain".into()),
                _ => None,
            };
            let normalized = content.replace("\r\n", "\n");
            let formatted = if language.as_deref() == Some("json")
                && !normalized.contains('\n')
                && !normalized.contains("{{")
                && let Ok(parsed) = serde_json::from_str::<Value>(&normalized)
            {
                serde_json::to_string_pretty(&parsed).unwrap_or(normalized)
            } else {
                normalized
            };
            let escaped = escape_http_separators(&formatted, "Request body", context, warnings);
            (ct, Some(escaped))
        }
        PostmanBody::UrlEncoded(params) => {
            let encoded = params
                .iter()
                .filter(|p| p.enabled && !p.key.is_empty())
                .map(|p| {
                    let k = encode_preserving_vars(&p.key, FORM_ENCODE_SET);
                    let v = encode_preserving_vars(&p.value, FORM_ENCODE_SET);
                    format!("{k}={v}")
                })
                .collect::<Vec<_>>()
                .join("&");
            if encoded.is_empty() {
                (None, None)
            } else {
                (
                    Some("application/x-www-form-urlencoded".into()),
                    Some(encoded),
                )
            }
        }
        PostmanBody::FormData(params) => render_formdata_body(params, context, warnings),
        PostmanBody::File { src } => {
            let filename = file_placeholder_name(src.as_deref(), "payload.bin");
            let rel = format!("./{filename}");
            warnings.push(format!("Replace placeholder file path in {context}: {rel}"));
            (
                Some("application/octet-stream".into()),
                Some(format!("< {rel}")),
            )
        }
        PostmanBody::GraphQl { query, variables } => {
            let mut obj = Map::new();
            obj.insert("query".into(), Value::String(query.clone()));
            if let Some(vars) = variables {
                match serde_json::from_str::<Value>(vars) {
                    Ok(v) => {
                        obj.insert("variables".into(), v);
                    }
                    Err(_) => {
                        obj.insert("variables".into(), Value::String(vars.clone()));
                    }
                }
            }
            let pretty =
                serde_json::to_string_pretty(&Value::Object(obj)).unwrap_or_else(|_| "{}".into());
            let escaped = escape_http_separators(&pretty, "GraphQL body", context, warnings);
            (Some("application/json".into()), Some(escaped))
        }
        PostmanBody::Unsupported(mode) => {
            warnings.push(format!(
                "Unsupported Postman body mode '{mode}' in {context}"
            ));
            (None, None)
        }
    }
}

fn render_formdata_body(
    params: &[PostmanFormParam],
    context: &str,
    warnings: &mut Vec<String>,
) -> (Option<String>, Option<String>) {
    let enabled: Vec<&PostmanFormParam> = params.iter().filter(|p| p.enabled).collect();
    if enabled.is_empty() {
        return (None, None);
    }

    let mut parts: Vec<RenderedMultipartPart> = Vec::with_capacity(enabled.len());
    let mut placeholders: Vec<String> = Vec::new();

    for param in enabled {
        let content_type = param
            .content_type
            .as_deref()
            .map(collapse_whitespace)
            .filter(|s| !s.is_empty());
        if param.is_file {
            let fallback = format!("{}.bin", slugify(&param.key, "file"));
            let filename = file_placeholder_name(param.src.as_deref(), &fallback);
            let rel = format!("./{filename}");
            let ct = content_type.unwrap_or_else(|| "application/octet-stream".into());
            parts.push(RenderedMultipartPart {
                name: param.key.clone(),
                filename: Some(filename),
                content_type: Some(ct),
                content: MultipartPartContent::BinaryFile(rel.clone()),
            });
            placeholders.push(rel);
        } else {
            let escaped_name = escape_disposition_param(&param.key);
            let sanitized = escape_http_separators(
                &param.value.replace("\r\n", "\n"),
                &format!("Multipart field '{escaped_name}'"),
                context,
                warnings,
            );
            parts.push(RenderedMultipartPart {
                name: param.key.clone(),
                filename: None,
                content_type,
                content: MultipartPartContent::Text(sanitized),
            });
        }
    }

    let (boundary, body) = render_multipart_parts(None, &parts);

    if !placeholders.is_empty() {
        warnings.push(format!(
            "Replace placeholder file path(s) in {context}: {}",
            placeholders.join(", ")
        ));
    }

    (
        Some(format!("multipart/form-data; boundary={boundary}")),
        Some(body),
    )
}

fn file_placeholder_name(src: Option<&str>, fallback: &str) -> String {
    let Some(raw) = src else {
        return fallback.to_owned();
    };
    // Extract basename across both POSIX `/` and Windows `\` separators.
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "." && *s != "..");
    match base {
        Some(name) if !name.contains(['\n', '\r', '"']) => name.to_owned(),
        _ => fallback.to_owned(),
    }
}

fn escape_http_separators(
    raw_text: &str,
    label: &str,
    context: &str,
    warnings: &mut Vec<String>,
) -> String {
    let (sanitized, had_separator) = crate::importer::escape_http_separators(raw_text);
    if had_separator {
        warnings.push(format!(
            "{label} in {context} contained a '###' line that was escaped to avoid splitting the .http block"
        ));
    }
    sanitized
}
