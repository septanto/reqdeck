use crate::{
    body::PreparedRequestBody,
    editor::SyntaxKind,
    env, parser,
    script::{self, ScriptExecutionContext, ScriptPlan},
    workspace::WorkspaceSession,
};
use anyhow::{Result, bail};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub struct PreparedRequest {
    pub request: parser::Request,
    pub prepared_body: PreparedRequestBody,
    pub name: String,
    pub request_id: Option<String>,
    pub file_path: PathBuf,
    pub workspace_root: PathBuf,
    pub script: Option<ScriptPlan>,
    pub script_context: Option<ScriptExecutionContext>,
    pub secret_mask: env::SecretMask,
}

/// Borrowed inputs required to resolve a request directly from `.http` source text.
pub struct SourceRequestContext<'a> {
    pub root: &'a Path,
    /// Supplies the environment, cached responses, script variables, and known secrets.
    pub session: &'a WorkspaceSession,
    pub file_path: &'a Path,
    pub source: &'a str,
    pub load_scripts: bool,
}

/// Resolve a request directly from `.http` source text without requiring an [`crate::editor::EditorBuffer`]
/// or autosave. Shared by GUI request execution and headless/CLI callers.
pub fn prepare_request_from_source<F>(
    ctx: SourceRequestContext<'_>,
    select: F,
) -> Result<PreparedRequest>
where
    F: for<'a> FnOnce(&'a str, &'a [parser::RequestBlock]) -> Result<&'a parser::RequestBlock>,
{
    let SourceRequestContext {
        root,
        session,
        file_path,
        source,
        load_scripts,
    } = ctx;
    let selected_environment = session.selected_environment();
    let cached_responses = session.cached_responses();
    let script_vars = session.script_vars();
    if SyntaxKind::for_path(file_path) != SyntaxKind::Http {
        bail!("Requests can only be sent from .http files");
    }
    let blocks = parser::parse(source);
    let block = select(source, &blocks)?;
    let request = block
        .request
        .as_ref()
        .map_err(|error| anyhow::anyhow!("{error}"))?
        .clone();
    let variables = env::Variables::load_with_overlay(
        root,
        selected_environment,
        source,
        script_vars.as_values_ref(),
    )?;
    let resolved =
        variables.resolve_request_with_tracking(request, root, file_path, cached_responses)?;
    let (resolved, prepared_body, accessed_process_vars) = (
        resolved.request,
        resolved.prepared_body,
        resolved.accessed_process_vars,
    );
    let mut secret_mask = env::SecretMask::from_values(
        variables.secret_mask_values(&accessed_process_vars, script_vars.as_values_ref()),
    );
    // Scripts mask their logs while running, so they need secrets seen by earlier requests too.
    secret_mask.merge(session.known_secrets());
    let script = if cfg!(feature = "scripting") && load_scripts {
        script::discover::load(root, file_path)?
    } else {
        None
    };
    let script_context = script.is_some().then(|| {
        let known_request_ids = blocks
            .iter()
            .filter_map(|b| b.request_id.clone())
            .collect::<BTreeSet<_>>();
        let environment_label = selected_environment.map(env::env_label);
        ScriptExecutionContext {
            variables,
            cached_responses: cached_responses.clone(),
            known_request_ids,
            accessed_process_vars,
            environment_label,
        }
    });
    Ok(PreparedRequest {
        request: resolved,
        prepared_body,
        name: block.name.clone(),
        request_id: block.request_id.clone(),
        file_path: file_path.to_path_buf(),
        workspace_root: root.to_path_buf(),
        script,
        script_context,
        secret_mask,
    })
}
