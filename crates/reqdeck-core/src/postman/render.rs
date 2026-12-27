use super::{
    PlannedFileKind, PostmanCollection, PostmanEnvironment, PostmanImportOptions,
    PostmanImportPlan, PostmanPlannedFile,
    parse::{
        ApiKeyLocation, PostmanAuth, PostmanBody, PostmanEvent, PostmanEventKind, PostmanFolder,
        PostmanFormParam, PostmanItem, PostmanRequestItem, PostmanUrl, PostmanVariable,
        split_js_lines,
    },
};
use crate::{
    env,
    openapi::{sanitize_var_name, slugify, validate_target_paths},
    script::discover::sidecar_path,
};
use anyhow::Result;
use base64::Engine as _;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Map, Value};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

const MAX_DESCRIPTION_CHARS: usize = 200;

/// RFC 3986 unreserved characters left unencoded in query parameter keys/values.
const QUERY_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Form-urlencoded characters left unencoded.
const FORM_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'*');

struct PlanBuilder<'a> {
    collection: &'a PostmanCollection,
    options: &'a PostmanImportOptions,
    files: Vec<PostmanPlannedFile>,
    warnings: Vec<String>,
    total_requests: usize,
}

#[derive(Clone)]
struct FolderContext<'a> {
    folder_trail: Vec<&'a str>,
    auth: Option<&'a PostmanAuth>,
    events: Vec<(&'a str, &'a PostmanEvent)>,
}

pub fn plan_import(
    collection: &PostmanCollection,
    environment: Option<&PostmanEnvironment>,
    options: &PostmanImportOptions,
) -> Result<PostmanImportPlan> {
    validate_target_paths(
        &options.target_folder,
        options.generate_env,
        &options.env_path,
    )?;

    let mut builder = PlanBuilder {
        collection,
        options,
        files: Vec::new(),
        warnings: collection.warnings.clone(),
        total_requests: 0,
    };

    let root_events: Vec<(&str, &PostmanEvent)> = collection
        .events
        .iter()
        .map(|ev| (collection.name.as_str(), ev))
        .collect();
    let root_ctx = FolderContext {
        folder_trail: Vec::new(),
        auth: collection.auth.as_ref(),
        events: root_events,
    };

    builder.visit_items(&collection.items, Path::new(""), &root_ctx, true);

    if options.generate_env {
        let env_contents = render_env_file(
            collection,
            environment,
            &options.env_path,
            options.blank_secrets,
            &mut builder.warnings,
        );
        builder.files.push(PostmanPlannedFile {
            path: options.env_path.clone(),
            relative_path: PathBuf::new(),
            contents: env_contents,
            request_count: 0,
            kind: PlannedFileKind::Env,
        });
    }

    Ok(PostmanImportPlan {
        title: collection.name.clone(),
        environment_name: environment.map(|e| e.name.clone()),
        request_count: builder.total_requests,
        files: builder.files,
        warnings: builder.warnings,
    })
}

impl<'a> PlanBuilder<'a> {
    fn visit_items(
        &mut self,
        items: &'a [PostmanItem],
        rel_dir: &Path,
        ctx: &FolderContext<'a>,
        is_root: bool,
    ) {
        let mut direct_requests: Vec<&'a PostmanRequestItem> = Vec::new();
        let mut non_empty_folders: Vec<&'a PostmanFolder> = Vec::new();

        for item in items {
            match item {
                PostmanItem::Request(req) => direct_requests.push(req.as_ref()),
                PostmanItem::Folder(folder) => {
                    if folder_has_requests(folder) {
                        non_empty_folders.push(folder);
                    } else {
                        self.warnings.push(format!(
                            "Skipped empty folder '{}'",
                            collapse_whitespace(&folder.name)
                        ));
                    }
                }
            }
        }

        let mut used_slugs: HashSet<String> = HashSet::new();

        if !direct_requests.is_empty() {
            let preferred = if is_root && non_empty_folders.is_empty() {
                self.collection.default_slug.as_str()
            } else {
                "requests"
            };
            let slug = deduplicate_slug(preferred, &mut used_slugs);
            let rel_http = rel_dir.join(format!("{slug}.http"));
            self.emit_http_group(&rel_http, &direct_requests, ctx);
        }

        for folder in non_empty_folders {
            let base_slug = slugify(&folder.name, "folder");
            let slug = deduplicate_slug(&base_slug, &mut used_slugs);

            let mut child_ctx = ctx.clone();
            child_ctx.folder_trail.push(folder.name.as_str());
            if let Some(auth) = folder.auth.as_ref() {
                child_ctx.auth = Some(auth);
            }
            for ev in &folder.events {
                child_ctx.events.push((folder.name.as_str(), ev));
            }

            if folder_has_non_empty_subfolders(folder) {
                let child_dir = rel_dir.join(&slug);
                self.visit_items(&folder.items, &child_dir, &child_ctx, false);
            } else {
                let requests: Vec<&'a PostmanRequestItem> = folder
                    .items
                    .iter()
                    .filter_map(|i| match i {
                        PostmanItem::Request(req) => Some(req.as_ref()),
                        PostmanItem::Folder(empty) => {
                            self.warnings.push(format!(
                                "Skipped empty folder '{}'",
                                collapse_whitespace(&empty.name)
                            ));
                            None
                        }
                    })
                    .collect();
                if !requests.is_empty() {
                    let rel_http = rel_dir.join(format!("{slug}.http"));
                    self.emit_http_group(&rel_http, &requests, &child_ctx);
                }
            }
        }
    }

    fn emit_http_group(
        &mut self,
        rel_http: &Path,
        requests: &[&'a PostmanRequestItem],
        ctx: &FolderContext<'a>,
    ) {
        let has_any_scripts =
            !ctx.events.is_empty() || requests.iter().any(|r| !r.events.is_empty());
        let emit_script = self.options.generate_scripts && has_any_scripts;

        let mut file_vars: Vec<(String, String)> = Vec::new();
        let mut seen_vars: HashSet<String> = HashSet::new();
        let mut used_req_ids: HashSet<String> = HashSet::new();
        let mut request_scripts: Vec<(String, &str, &[PostmanEvent])> = Vec::new();
        let mut blocks: Vec<String> = Vec::with_capacity(requests.len());

        let mut declare_var = |name: String, value: String| {
            if seen_vars.insert(name.clone()) {
                file_vars.push((name, value));
            }
        };

        for req_item in requests {
            let req_id = if emit_script && !req_item.events.is_empty() {
                let base = sanitize_request_id(&req_item.name);
                let id = deduplicate_slug(&base, &mut used_req_ids);
                request_scripts.push((id.clone(), req_item.name.as_str(), &req_item.events));
                Some(id)
            } else {
                None
            };

            let block = render_request_block(
                req_item,
                req_id.as_deref(),
                ctx.auth,
                self.options.blank_secrets,
                &mut declare_var,
                &mut self.warnings,
            );
            blocks.push(block);
        }

        let mut http_out = String::new();
        let title = collapse_whitespace(&self.collection.name);
        if ctx.folder_trail.is_empty() {
            http_out.push_str(&format!("# Imported from Postman collection: {title}\n"));
        } else {
            let trail = ctx
                .folder_trail
                .iter()
                .map(|s| collapse_whitespace(s))
                .collect::<Vec<_>>()
                .join(" / ");
            http_out.push_str(&format!(
                "# Imported from Postman collection: {title} — {trail}\n"
            ));
        }

        if !file_vars.is_empty() {
            http_out.push('\n');
            for (name, value) in &file_vars {
                let safe = collapse_whitespace(value);
                http_out.push_str(&format!("@{name} = {safe}\n"));
            }
        }

        for block in blocks {
            http_out.push('\n');
            http_out.push_str(&block);
        }

        let full_http = self.options.target_folder.join(rel_http);
        let request_count = requests.len();
        self.total_requests += request_count;
        self.files.push(PostmanPlannedFile {
            path: full_http.clone(),
            relative_path: rel_http.to_path_buf(),
            contents: http_out,
            request_count,
            kind: PlannedFileKind::Http,
        });

        if emit_script {
            let rel_js = sidecar_path(rel_http);
            let full_js = self.options.target_folder.join(&rel_js);
            let js_contents = render_script_stub(
                &self.collection.name,
                rel_http,
                &ctx.events,
                &request_scripts,
            );
            self.files.push(PostmanPlannedFile {
                path: full_js,
                relative_path: rel_js,
                contents: js_contents,
                request_count: 0,
                kind: PlannedFileKind::Script,
            });
        }
    }
}

fn folder_has_requests(folder: &PostmanFolder) -> bool {
    folder.items.iter().any(|item| match item {
        PostmanItem::Request(_) => true,
        PostmanItem::Folder(child) => folder_has_requests(child),
    })
}

fn folder_has_non_empty_subfolders(folder: &PostmanFolder) -> bool {
    folder.items.iter().any(|item| match item {
        PostmanItem::Folder(child) => folder_has_requests(child),
        PostmanItem::Request(_) => false,
    })
}

fn render_request_block<F>(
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

    let mut out = String::new();
    out.push_str(&format!("### {title}\n"));

    if let Some(id) = request_id {
        out.push_str(&format!("# @name {id}\n"));
    }

    let description = req.description.as_deref().or(item.description.as_deref());
    if let Some(desc) = description {
        let collapsed = collapse_whitespace(desc);
        if !collapsed.is_empty() && collapsed != title {
            out.push_str(&format!(
                "# {}\n",
                truncate_chars(&collapsed, MAX_DESCRIPTION_CHARS)
            ));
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
    let mut auth_comment: Option<String> = None;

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
                            auth_comment = Some(format!(
                                "# Basic auth (base64 of {safe_user}:{comment_pass})"
                            ));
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
                auth_comment = Some(format!("# Auth: {kind} (configure manually)"));
            }
        }
    }

    if let Some(comment) = auth_comment {
        out.push_str(&comment);
        out.push('\n');
    }

    // Build URL and query continuation lines.
    let (base_url, query_lines) = render_url_and_query(
        &req.url,
        auth_query.as_ref(),
        blank_secrets,
        &context,
        declare_var,
        warnings,
    );
    out.push_str(&format!("{} {}\n", req.method, base_url));
    for qline in query_lines {
        out.push_str(&qline);
        out.push('\n');
    }

    // Prepare body first so we know if we need to infer a Content-Type header (and boundary).
    let (inferred_ct, body_text) = render_body(req.body.as_ref(), &context, warnings);

    // Emit headers.
    if let Some((k, v)) = auth_header {
        out.push_str(&format!("{k}: {v}\n"));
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
            out.push_str(&format!("{key}: {val}\n"));
        } else {
            out.push_str(&format!("# {key}: {val}\n"));
        }
    }

    if !has_content_type && let Some(ct) = inferred_ct {
        out.push_str(&format!("Content-Type: {ct}\n"));
    }

    if let Some(body) = body_text {
        out.push('\n');
        out.push_str(&body);
        if !body.ends_with('\n') {
            out.push('\n');
        }
    }

    out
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
) -> (String, Vec<String>)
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

    let mut query_lines = Vec::new();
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
                query_lines.push(format_query_line(prefix, &key, &param.value));
            } else {
                let prefix = if first_enabled { '?' } else { '&' };
                query_lines.push(format!(
                    "# {}",
                    format_query_line(prefix, &key, &param.value)
                ));
            }
        }
        if let Some((key, val)) = auth_query {
            let prefix = if first_enabled { '?' } else { '&' };
            query_lines.push(format_query_line(prefix, key, val));
        }
    }

    (base, query_lines)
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

    let mut rendered_parts: Vec<String> = Vec::with_capacity(enabled.len());
    let mut placeholders: Vec<String> = Vec::new();

    for param in enabled {
        let escaped_name = collapse_whitespace(&param.key)
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let content_type = param
            .content_type
            .as_deref()
            .map(collapse_whitespace)
            .filter(|s| !s.is_empty());
        if param.is_file {
            let fallback = format!("{}.bin", slugify(&param.key, "file"));
            let filename = file_placeholder_name(param.src.as_deref(), &fallback);
            let rel = format!("./{filename}");
            let ct = content_type
                .as_deref()
                .unwrap_or("application/octet-stream");
            rendered_parts.push(format!(
                "Content-Disposition: form-data; name=\"{escaped_name}\"; filename=\"{filename}\"\n\
                 Content-Type: {ct}\n\n\
                 < {rel}\n"
            ));
            placeholders.push(rel);
        } else {
            let sanitized = escape_http_separators(
                &param.value.replace("\r\n", "\n"),
                &format!("Multipart field '{escaped_name}'"),
                context,
                warnings,
            );
            if let Some(ct) = content_type {
                rendered_parts.push(format!(
                    "Content-Disposition: form-data; name=\"{escaped_name}\"\n\
                     Content-Type: {ct}\n\n\
                     {sanitized}\n"
                ));
            } else {
                rendered_parts.push(format!(
                    "Content-Disposition: form-data; name=\"{escaped_name}\"\n\n\
                     {sanitized}\n"
                ));
            }
        }
    }

    let mut boundary = "ReqDeckBoundary".to_owned();
    let mut suffix = 1usize;
    while rendered_parts.iter().any(|part| part.contains(&boundary)) {
        boundary = format!("ReqDeckBoundary{suffix}");
        suffix += 1;
    }

    let mut body = String::new();
    for part in rendered_parts {
        body.push_str("--");
        body.push_str(&boundary);
        body.push('\n');
        body.push_str(&part);
    }
    body.push_str("--");
    body.push_str(&boundary);
    body.push_str("--");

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
        warnings.push(format!(
            "{label} in {context} contained a '###' line that was escaped to avoid splitting the .http block"
        ));
    }
    sanitized.join("\n")
}

fn render_env_file(
    collection: &PostmanCollection,
    environment: Option<&PostmanEnvironment>,
    env_path: &Path,
    blank_secrets: bool,
    warnings: &mut Vec<String>,
) -> String {
    let mut out = String::new();
    let title = collapse_whitespace(&collection.name);
    match environment {
        Some(env_doc) => {
            let env_name = collapse_whitespace(&env_doc.name);
            out.push_str(&format!(
                "# Imported from Postman collection '{title}' + environment '{env_name}'\n"
            ));
        }
        None => {
            out.push_str(&format!("# Imported from Postman collection '{title}'\n"));
        }
    }

    // Merge collection variables and optional Postman environment variables (environment wins,
    // while preserving `is_secret` if either source marks the variable as secret).
    let mut order: Vec<String> = Vec::new();
    let mut merged: HashMap<String, PostmanVariable> = HashMap::new();
    let merge_var = |order: &mut Vec<String>,
                     merged: &mut HashMap<String, PostmanVariable>,
                     var: &PostmanVariable| {
        if let Some(prev) = merged.get(var.key.as_str()) {
            let mut next = var.clone();
            next.is_secret = prev.is_secret || var.is_secret;
            merged.insert(var.key.clone(), next);
        } else {
            order.push(var.key.clone());
            merged.insert(var.key.clone(), var.clone());
        }
    };
    for var in &collection.variables {
        merge_var(&mut order, &mut merged, var);
    }
    if let Some(env_doc) = environment {
        for var in &env_doc.values {
            merge_var(&mut order, &mut merged, var);
        }
    }

    let mut blanked_secrets = 0usize;
    if order.is_empty() {
        out.push_str("# No variables defined in the imported Postman file(s).\n");
    } else {
        out.push('\n');
        for key in order {
            let var = &merged[&key];
            let is_secret = var.is_secret || env::is_secret_name(&var.key);
            let should_blank =
                blank_secrets && is_secret && !var.value.is_empty() && !var.value.contains("{{");

            let (rendered_val, unrepresentable) = if should_blank {
                blanked_secrets += 1;
                (String::new(), false)
            } else {
                match format_env_value(&var.key, &var.value, warnings) {
                    EnvValueResult::Valid(val) => (val, false),
                    EnvValueResult::Unrepresentable(val) => (val, true),
                }
            };

            if !env::is_valid_name(&var.key) {
                warnings.push(format!(
                    "Variable '{}' is not a valid ReqDeck identifier and was commented out in {}",
                    collapse_whitespace(&var.key),
                    crate::fs_safe::format_posix_path(env_path)
                ));
                out.push_str(&format!(
                    "# {}={}\n",
                    collapse_whitespace(&var.key),
                    rendered_val
                ));
                continue;
            }

            if var.enabled && !unrepresentable {
                out.push_str(&format!("{}={}\n", var.key, rendered_val));
            } else {
                out.push_str(&format!("# {}={}\n", var.key, rendered_val));
            }
        }
    }

    if blanked_secrets > 0 {
        let noun = if blanked_secrets == 1 {
            "value"
        } else {
            "values"
        };
        warnings.push(format!(
            "Blanked {blanked_secrets} secret-named variable {noun} in {}",
            crate::fs_safe::format_posix_path(env_path)
        ));
    }

    out.push_str(
        "\n# Supply secrets via explicit {{$env.VAR}} placeholders (e.g. token={{$env.API_TOKEN}}) or a gitignored env/*.env file.\n",
    );
    out
}

enum EnvValueResult {
    Valid(String),
    Unrepresentable(String),
}

fn format_env_value(key: &str, raw: &str, warnings: &mut Vec<String>) -> EnvValueResult {
    let mut clean = if raw.contains('\n') || raw.contains('\r') {
        warnings.push(format!(
            "Multiline variable '{key}' had newlines replaced with spaces in the generated .env file"
        ));
        raw.replace("\r\n", " ").replace(['\r', '\n'], " ")
    } else {
        raw.to_owned()
    };
    if clean.contains('\0') {
        warnings.push(format!(
            "Variable '{key}' contained NUL bytes which were removed in the generated .env file"
        ));
        clean.retain(|ch| ch != '\0');
    }

    if clean.is_empty() {
        return EnvValueResult::Valid(String::new());
    }
    let needs_quotes = clean.starts_with(char::is_whitespace)
        || clean.ends_with(char::is_whitespace)
        || clean.starts_with(['"', '\'']);
    if !needs_quotes {
        EnvValueResult::Valid(clean)
    } else if !clean.contains('"') {
        EnvValueResult::Valid(format!("\"{clean}\""))
    } else if !clean.contains('\'') {
        EnvValueResult::Valid(format!("'{clean}'"))
    } else {
        warnings.push(format!(
            "Variable '{key}' contains both single and double quotes and cannot be validly quoted in .env; commented out"
        ));
        EnvValueResult::Unrepresentable(clean)
    }
}

fn render_script_stub(
    collection_name: &str,
    rel_http: &Path,
    inherited_events: &[(&str, &PostmanEvent)],
    request_scripts: &[(String, &str, &[PostmanEvent])],
) -> String {
    let mut out = String::new();
    let title = collapse_whitespace(collection_name);
    let http_posix = crate::fs_safe::format_posix_path(rel_http);
    out.push_str(&format!(
        "// Commented Postman script stub for {http_posix} (imported from '{title}')\n"
    ));
    out.push_str(
        "// Port Postman pm.* calls to ReqDeck's synchronous JS API before uncommenting:\n",
    );
    out.push_str("//   pm.environment.get/set(k, v) -> vars.get/set(k, v)\n");
    out.push_str("//   pm.response.json()           -> res.json()\n");
    out.push_str("//   pm.test(name, fn)            -> test(name, fn)\n");
    out.push_str("//   pm.expect(v).to.eql(x)       -> expect(v).toEqual(x)\n");

    let pre_inherited: Vec<(&str, &PostmanEvent)> = inherited_events
        .iter()
        .copied()
        .filter(|(_, ev)| ev.listen == PostmanEventKind::PreRequest)
        .collect();
    let test_inherited: Vec<(&str, &PostmanEvent)> = inherited_events
        .iter()
        .copied()
        .filter(|(_, ev)| ev.listen == PostmanEventKind::Test)
        .collect();

    if !pre_inherited.is_empty() {
        out.push_str("\n// beforeEach((req) => {\n");
        for (scope, ev) in pre_inherited {
            out.push_str(&format!(
                "//   // Postman prerequest from '{}':\n",
                collapse_whitespace(scope)
            ));
            for line in &ev.lines {
                push_commented_js_line(&mut out, "//   ", line);
            }
        }
        out.push_str("// });\n");
    }

    if !test_inherited.is_empty() {
        out.push_str("\n// afterEach((res) => {\n");
        for (scope, ev) in test_inherited {
            out.push_str(&format!(
                "//   // Postman test script from '{}':\n",
                collapse_whitespace(scope)
            ));
            for line in &ev.lines {
                push_commented_js_line(&mut out, "//   ", line);
            }
        }
        out.push_str("// });\n");
    }

    for (req_id, req_name, events) in request_scripts {
        let pre: Vec<&PostmanEvent> = events
            .iter()
            .filter(|ev| ev.listen == PostmanEventKind::PreRequest)
            .collect();
        let tests: Vec<&PostmanEvent> = events
            .iter()
            .filter(|ev| ev.listen == PostmanEventKind::Test)
            .collect();
        if pre.is_empty() && tests.is_empty() {
            continue;
        }
        out.push_str(&format!(
            "\n// Request: {}\n// request(\"{req_id}\", {{\n",
            collapse_whitespace(req_name)
        ));
        if !pre.is_empty() {
            out.push_str("//   before(req) {\n");
            for ev in pre {
                for line in &ev.lines {
                    push_commented_js_line(&mut out, "//     ", line);
                }
            }
            out.push_str("//   },\n");
        }
        if !tests.is_empty() {
            out.push_str("//   after(res) {\n");
            for ev in tests {
                for line in &ev.lines {
                    push_commented_js_line(&mut out, "//     ", line);
                }
            }
            out.push_str("//   },\n");
        }
        out.push_str("// });\n");
    }

    out
}

fn push_commented_js_line(out: &mut String, prefix: &str, raw_line: &str) {
    let segments = split_js_lines(raw_line);
    if segments.is_empty() {
        out.push_str(prefix);
        out.push('\n');
        return;
    }
    for segment in segments {
        out.push_str(prefix);
        out.push_str(&segment);
        out.push('\n');
    }
}

fn sanitize_request_id(name: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !out.is_empty() && !prev_sep {
            out.push('_');
            prev_sep = true;
        }
    }
    let trimmed = out.trim_matches('_').to_owned();
    if trimmed.is_empty() {
        return "request".into();
    }
    if trimmed.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("req_{trimmed}")
    } else {
        trimmed
    }
}

fn deduplicate_slug(base: &str, used: &mut HashSet<String>) -> String {
    let mut candidate = base.to_owned();
    let mut suffix = 2usize;
    while !used.insert(candidate.clone()) {
        candidate = format!("{base}-{suffix}");
        suffix += 1;
    }
    candidate
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    let mut chars = input.chars();
    let mut out: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}
