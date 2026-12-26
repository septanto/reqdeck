use super::{collapse_whitespace, is_reserved_env_var, replace_brace_templates};
use crate::openapi::{OpenApiSpec, resolve::Resolver, sanitize_var_name};
use serde_json::Value;
use std::{collections::HashSet, path::Path};

pub(super) fn render_env_file(
    spec: &OpenApiSpec,
    env_path: &Path,
    resolver: &mut Resolver<'_>,
) -> String {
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
        "\n# Supply secrets via explicit {{$env.VAR}} placeholders (e.g. token={{$env.API_TOKEN}}) or a gitignored env/*.env file.\n",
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

    let mut extra_vars: Vec<(String, String)> = Vec::new();
    let mut seen_extra: HashSet<String> = HashSet::new();

    let substituted = replace_brace_templates(&raw_url, |var_name, out| {
        let default_val = variables
            .and_then(|vars| vars.get(var_name))
            .and_then(|v| v.get("default"))
            .and_then(Value::as_str)
            .map(collapse_whitespace)
            .filter(|s| !s.is_empty());
        if let Some(default_val) = default_val {
            out.push_str(&default_val);
        } else {
            let sanitized = sanitize_var_name(var_name);
            if !is_reserved_env_var(&sanitized) && seen_extra.insert(sanitized.clone()) {
                extra_vars.push((sanitized.clone(), String::new()));
            }
            out.push_str("{{");
            out.push_str(&sanitized);
            out.push_str("}}");
        }
    });

    let trimmed = substituted.trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    let is_absolute =
        lower.starts_with("http://") || lower.starts_with("https://") || trimmed.starts_with("{{");

    if is_absolute {
        (trimmed.to_owned(), extra_vars)
    } else if trimmed.starts_with("//") {
        let normalized = format!("https:{trimmed}");
        if warn_on_relative {
            resolver.warn(format!(
                "Protocol-relative server URL '{raw_url}' was prefixed with https: in {}",
                crate::fs_safe::format_posix_path(env_path)
            ));
        }
        (normalized, extra_vars)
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
                crate::fs_safe::format_posix_path(env_path)
            ));
        }
        (normalized, extra_vars)
    }
}
