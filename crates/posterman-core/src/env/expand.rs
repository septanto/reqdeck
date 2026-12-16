use super::{
    ResolvedVar, Values, VarInspection, VarLayer, Variables, is_masked_var, is_secret_name,
    parse::is_valid_name,
};
use crate::{
    body::{
        self, FileDirectiveKind, MultipartPartContent, PreparedBody, PreparedMultipartPart,
        PreparedPartContent,
    },
    parser::Request,
    response_ref::{ResponseCache, ResponseRef},
};
use anyhow::{Context, Result, bail};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
};

pub(super) const MAX_EXPANSION_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_DEPTH: usize = 32;

#[derive(Default)]
struct ExpandState<'a> {
    stack: Vec<String>,
    cache: Values,
    response_ctx: Option<(&'a Path, &'a ResponseCache)>,
    json_cache: HashMap<(PathBuf, String), serde_json::Value>,
    accessed_process: Option<&'a mut BTreeSet<String>>,
    script_overlay: Option<&'a Values>,
    touched_secret: Option<&'a mut bool>,
}

impl Variables {
    /// Resolve the winning raw value and layer for `name`, honoring precedence:
    /// `file @var → script overlay (literal) → env/*.env → .env.local → process`.
    ///
    /// When `live_overlay` is `Some(overlay)`, it replaces `self.script_overlay`:
    /// keys removed from `overlay` fall back to any underlying `env/*.env`, `.env.local`, or
    /// process entry in `base_entries`.
    pub(super) fn resolve_raw_layer<'a>(
        &'a self,
        name: &str,
        live_overlay: Option<&'a Values>,
    ) -> Option<(&'a str, VarLayer)> {
        let overlay = live_overlay.unwrap_or(&self.script_overlay);
        let base = self.base_entries.get(name);
        if let Some(entry) = base
            && entry.layer == VarLayer::File
        {
            return Some((entry.value.as_str(), VarLayer::File));
        }
        if let Some(value) = overlay.get(name) {
            return Some((value.as_str(), VarLayer::Script));
        }
        base.map(|entry| (entry.value.as_str(), entry.layer.clone()))
    }

    pub fn get(&self, name: &str) -> Option<ResolvedVar> {
        self.resolve_raw_layer(name, None)
            .map(|(value, layer)| ResolvedVar {
                value: value.to_owned(),
                layer,
            })
    }

    /// Collect secret values (>= 4 chars, deduplicated, sorted longest-first) for
    /// best-effort log masking:
    /// - all values from `.env.local`,
    /// - process env values whose key was accessed or matches [`is_secret_name`], and
    /// - script overlay values (initial or newly set) whose key matches [`is_secret_name`].
    pub fn secret_mask_values(
        &self,
        accessed_process_names: &BTreeSet<String>,
        extra_script_vars: &BTreeMap<String, String>,
    ) -> Vec<String> {
        let mut secrets = BTreeSet::new();
        let mut push = |value: &str| {
            if value.chars().count() >= 4 {
                secrets.insert(value.to_owned());
            }
        };
        for value in &self.local_secrets {
            push(value);
        }
        for value in &self.process_secrets {
            push(value);
        }
        for name in accessed_process_names {
            if let Some(entry) = self.base_entries.get(name)
                && entry.layer == VarLayer::Process
            {
                push(&entry.value);
            }
        }
        for (name, value) in &self.script_overlay {
            if is_secret_name(name) {
                push(value);
            }
        }
        for (name, value) in extra_script_vars {
            if is_secret_name(name) {
                push(value);
            }
        }
        let mut list: Vec<String> = secrets.into_iter().collect();
        list.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        list
    }

    pub fn interpolate(&self, text: &str) -> Result<String> {
        let mut state = ExpandState::default();
        self.expand(text, &mut state)
    }

    pub fn interpolate_with_responses(
        &self,
        text: &str,
        current_file: &Path,
        responses: &ResponseCache,
    ) -> Result<String> {
        let mut state = ExpandState {
            response_ctx: Some((current_file, responses)),
            ..ExpandState::default()
        };
        self.expand(text, &mut state)
    }

    /// Resolve a single variable for UI hover inspection, tracking transitive secret
    /// dependencies across nested `{{...}}` placeholders.
    pub fn inspect(&self, name: &str) -> Option<VarInspection> {
        let (raw_value, layer) = self.resolve_raw_layer(name, None)?;
        if is_masked_var(&layer, name) {
            return Some(VarInspection {
                value: None,
                layer,
                expanded: false,
                masked: true,
            });
        }
        if layer == VarLayer::Script {
            return Some(VarInspection {
                value: Some(raw_value.to_owned()),
                layer,
                expanded: true,
                masked: false,
            });
        }
        let mut touched_secret = false;
        let mut state = ExpandState {
            stack: vec![name.to_owned()],
            touched_secret: Some(&mut touched_secret),
            ..ExpandState::default()
        };
        let expanded = self.expand(raw_value, &mut state);
        if touched_secret {
            return Some(VarInspection {
                value: None,
                layer,
                expanded: expanded.is_ok(),
                masked: true,
            });
        }
        let (value, is_expanded) = match expanded {
            Ok(value) => (value, true),
            Err(_) => (raw_value.to_owned(), false),
        };
        Some(VarInspection {
            value: Some(value),
            layer,
            expanded: is_expanded,
            masked: false,
        })
    }

    /// Resolve a single variable by name (expanding nested `{{...}}` and `# @name` response
    /// references except for literal `VarLayer::Script` values). Returns `Ok(None)` when
    /// undefined, or `Ok(Some((expanded_value, layer, accessed_process_vars)))`.
    pub fn get_expanded_with_responses(
        &self,
        name: &str,
        current_file: &Path,
        responses: &ResponseCache,
    ) -> Result<Option<(String, VarLayer, BTreeSet<String>)>> {
        self.get_expanded_with_responses_and_overlay(name, current_file, responses, None)
    }

    /// Like [`Self::get_expanded_with_responses`], but expands against a live script overlay.
    ///
    /// `script_overlay` is authoritative for `VarLayer::Script` entries: values present in the
    /// overlay win over the send-start snapshot (except when a file `@var` shadows the name),
    /// and script entries missing from the overlay are treated as unset for this send.
    pub fn get_expanded_with_responses_and_overlay(
        &self,
        name: &str,
        current_file: &Path,
        responses: &ResponseCache,
        script_overlay: Option<&Values>,
    ) -> Result<Option<(String, VarLayer, BTreeSet<String>)>> {
        let Some((raw_value, layer)) = self.resolve_raw_layer(name, script_overlay) else {
            return Ok(None);
        };
        let mut accessed_process = BTreeSet::new();
        if layer == VarLayer::Process {
            accessed_process.insert(name.to_owned());
        }
        if layer == VarLayer::Script {
            return Ok(Some((raw_value.to_owned(), layer, accessed_process)));
        }
        let mut state = ExpandState {
            stack: vec![name.to_owned()],
            response_ctx: Some((current_file, responses)),
            accessed_process: Some(&mut accessed_process),
            script_overlay,
            ..ExpandState::default()
        };
        let expanded = self.expand(raw_value, &mut state)?;
        Ok(Some((expanded, layer, accessed_process)))
    }

    fn expand(&self, text: &str, state: &mut ExpandState<'_>) -> Result<String> {
        let mut output = String::new();
        let mut rest = text;
        while let Some(start) = rest.find("{{") {
            push_bounded(&mut output, &rest[..start])?;
            let placeholder = &rest[start + 2..];
            let Some(end) = placeholder.find("}}") else {
                bail!("Unclosed variable placeholder");
            };
            let name = placeholder[..end].trim();
            if let Some(reference) = ResponseRef::parse(name)? {
                let value = match state.response_ctx {
                    Some((current_file, responses)) => {
                        let target_file = reference.target_file(current_file);
                        let Some(cached) = responses.get(target_file, &reference.request_id) else {
                            bail!(
                                "Request {} has not been run yet",
                                reference.display_target(current_file)
                            );
                        };
                        reference.extract_with_json_cache(
                            cached,
                            target_file,
                            &mut state.json_cache,
                        )?
                    }
                    None => {
                        bail!("Request '{}' has not been run yet", reference.request_id);
                    }
                };
                // Extracted response values are inserted literally and never re-expanded.
                push_bounded(&mut output, &value)?;
                rest = &placeholder[end + 2..];
                continue;
            }
            if !is_valid_name(name) {
                bail!("Invalid variable placeholder name");
            }
            if state.stack.iter().any(|item| item == name) {
                bail!(
                    "Cyclic variable reference: {} -> {name}",
                    state.stack.join(" -> ")
                );
            }
            if state.stack.len() >= MAX_DEPTH {
                bail!("Variable nesting exceeds {MAX_DEPTH} levels");
            }
            if !state.cache.contains_key(name) {
                let Some((raw_value, layer)) = self.resolve_raw_layer(name, state.script_overlay)
                else {
                    bail!("Undefined variable: {name}");
                };
                if layer == VarLayer::Process
                    && let Some(set) = state.accessed_process.as_deref_mut()
                {
                    set.insert(name.to_owned());
                }
                if let Some(secret_flag) = state.touched_secret.as_deref_mut()
                    && is_masked_var(&layer, name)
                {
                    *secret_flag = true;
                }
                let expanded = if layer == VarLayer::Script {
                    // Script-set variables are inserted literally and never re-expanded.
                    raw_value.to_owned()
                } else {
                    state.stack.push(name.into());
                    let value = self.expand(raw_value, state)?;
                    state.stack.pop();
                    value
                };
                state.cache.insert(name.into(), expanded);
            }
            push_bounded(&mut output, &state.cache[name])?;
            rest = &placeholder[end + 2..];
        }
        push_bounded(&mut output, rest)?;
        Ok(output)
    }

    pub fn resolve_request(&self, request: Request) -> Result<Request> {
        Ok(self.resolve_request_inner(request, None)?.0)
    }

    pub fn resolve_request_with_responses(
        &self,
        request: Request,
        current_file: &Path,
        responses: &ResponseCache,
    ) -> Result<Request> {
        Ok(self
            .resolve_request_inner(request, Some((current_file, responses)))?
            .0)
    }

    /// Resolve a request and also return the set of process environment variable names
    /// touched during resolution (for best-effort secret masking in script logs).
    pub fn resolve_request_with_responses_tracking(
        &self,
        request: Request,
        current_file: &Path,
        responses: &ResponseCache,
    ) -> Result<(Request, BTreeSet<String>)> {
        self.resolve_request_inner(request, Some((current_file, responses)))
    }

    /// Resolve a request, parsing any `< path` / `<@ path` file references and multipart
    /// structure *before* variable interpolation so variable values cannot inject file
    /// directives or spoof multipart boundaries.
    pub fn resolve_request_with_body_tracking(
        &self,
        request: Request,
        workspace_root: &Path,
        current_file: &Path,
        responses: &ResponseCache,
    ) -> Result<(Request, PreparedBody, BTreeSet<String>)> {
        self.resolve_request_core(
            request,
            Some((current_file, responses)),
            Some(workspace_root),
        )
    }

    fn resolve_request_inner(
        &self,
        request: Request,
        response_ctx: Option<(&Path, &ResponseCache)>,
    ) -> Result<(Request, BTreeSet<String>)> {
        let (resolved, _, accessed_process) =
            self.resolve_request_core(request, response_ctx, None)?;
        Ok((resolved, accessed_process))
    }

    fn resolve_request_core(
        &self,
        request: Request,
        response_ctx: Option<(&Path, &ResponseCache)>,
        body_workspace_root: Option<&Path>,
    ) -> Result<(Request, PreparedBody, BTreeSet<String>)> {
        let mut accessed_process = BTreeSet::new();
        let mut state = ExpandState {
            response_ctx,
            accessed_process: Some(&mut accessed_process),
            ..ExpandState::default()
        };
        let mut interpolate = |text: &str| {
            state.stack.clear();
            self.expand(text, &mut state)
        };
        let method = interpolate(&request.method).context("Could not resolve request method")?;
        let url = interpolate(&request.url).context("Could not resolve request URL")?;
        let mut headers = Vec::with_capacity(request.headers.len());
        for (name, value) in &request.headers {
            let resolved_name = interpolate(name).context("Could not resolve header name")?;
            let resolved_value = interpolate(value).context("Could not resolve header value")?;
            headers.push((resolved_name, resolved_value));
        }

        let body_ctx = body_workspace_root.zip(response_ctx.map(|(file, _)| file));
        let (body, prepared_body) = if let Some((workspace_root, current_file)) = body_ctx
            && let Some(boundary) = body::extract_multipart_boundary(&headers)
            && let Some(raw_body) = request.body.as_deref()
        {
            resolve_multipart_body(
                workspace_root,
                current_file,
                &headers,
                raw_body,
                boundary,
                &mut interpolate,
            )?
        } else if let Some((workspace_root, current_file)) = body_ctx
            && let Some(raw_body) = request.body.as_deref()
            && let Some(directive) = body::parse_whole_body_file_directive(raw_body)
        {
            let resolved_path =
                interpolate(directive.path).context("Could not resolve file reference path")?;
            match directive.kind {
                FileDirectiveKind::Binary => (
                    None,
                    PreparedBody::BinaryFile {
                        path: resolved_path,
                    },
                ),
                FileDirectiveKind::Template => {
                    let template =
                        body::read_template_file(workspace_root, current_file, &resolved_path)?;
                    let expanded =
                        interpolate(&template).context("Could not resolve template file body")?;
                    (Some(expanded), PreparedBody::Inline)
                }
            }
        } else {
            let body = request
                .body
                .as_deref()
                .map(|body| interpolate(body).context("Could not resolve request body"))
                .transpose()?;
            (body, PreparedBody::Inline)
        };

        Ok((
            Request {
                method,
                url,
                version: request.version,
                headers,
                body,
            },
            prepared_body,
            accessed_process,
        ))
    }
}

fn resolve_multipart_body(
    workspace_root: &Path,
    current_file: &Path,
    headers: &[(String, String)],
    raw_body: &str,
    boundary: String,
    interpolate: &mut impl FnMut(&str) -> Result<String>,
) -> Result<(Option<String>, PreparedBody)> {
    let content_type_count = headers
        .iter()
        .filter(|(name, _)| name.trim().eq_ignore_ascii_case("content-type"))
        .count();
    if content_type_count > 1 {
        bail!(
            "Multipart request has multiple Content-Type headers; keep a single Content-Type with boundary '{boundary}'"
        );
    }
    let parsed_parts = body::parse_multipart_body(raw_body, &boundary)?;
    let mut prepared_parts = Vec::with_capacity(parsed_parts.len());
    for part in parsed_parts {
        let mut part_headers = Vec::with_capacity(part.headers.len());
        for (h_name, h_val) in &part.headers {
            let resolved_name =
                interpolate(h_name).context("Could not resolve multipart part header")?;
            let resolved_val =
                interpolate(h_val).context("Could not resolve multipart part header")?;
            body::validate_multipart_part_header(&resolved_name, &resolved_val)?;
            part_headers.push((resolved_name, resolved_val));
        }
        let content = match part.content {
            MultipartPartContent::Text(text) => PreparedPartContent::Text(
                interpolate(&text).context("Could not resolve multipart part body")?,
            ),
            MultipartPartContent::BinaryFile(path) => PreparedPartContent::BinaryFile(
                interpolate(&path).context("Could not resolve multipart file path")?,
            ),
            MultipartPartContent::TemplateFile(path) => {
                let resolved_path =
                    interpolate(&path).context("Could not resolve multipart file path")?;
                let template =
                    body::read_template_file(workspace_root, current_file, &resolved_path)?;
                let expanded =
                    interpolate(&template).context("Could not resolve multipart template file")?;
                PreparedPartContent::Text(expanded)
            }
        };
        prepared_parts.push(PreparedMultipartPart {
            headers: part_headers,
            content,
        });
    }
    Ok((
        None,
        PreparedBody::Multipart {
            boundary,
            parts: prepared_parts,
        },
    ))
}

fn push_bounded(output: &mut String, text: &str) -> Result<()> {
    if output.len().saturating_add(text.len()) > MAX_EXPANSION_BYTES {
        bail!("Expanded value exceeds the 8 MiB limit");
    }
    output.push_str(text);
    Ok(())
}
