use crate::{
    body::PreparedBody,
    editor::SyntaxKind,
    env, parser,
    response_ref::ResponseCache,
    script::{self, ScriptExecutionContext, ScriptPlan, ScriptVars},
};
use anyhow::{Result, bail};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub struct PreparedRequest {
    pub request: parser::Request,
    pub prepared_body: PreparedBody,
    pub name: String,
    pub request_id: Option<String>,
    pub file_path: PathBuf,
    pub workspace_root: PathBuf,
    pub selected_environment: Option<PathBuf>,
    pub script: Option<ScriptPlan>,
    pub script_context: Option<ScriptExecutionContext>,
}

/// Borrowed inputs required to resolve a request directly from `.http` source text.
pub struct SourceRequestContext<'a> {
    pub root: &'a Path,
    pub selected_environment: Option<&'a Path>,
    pub file_path: &'a Path,
    pub source: &'a str,
    pub cached_responses: &'a ResponseCache,
    pub script_vars: &'a ScriptVars,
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
        selected_environment,
        file_path,
        source,
        cached_responses,
        script_vars,
        load_scripts,
    } = ctx;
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
        &script_vars.as_values(),
    )?;
    let (resolved, prepared_body, accessed_process_vars) =
        variables.resolve_request_with_body_tracking(request, root, file_path, cached_responses)?;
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
        let file_var_names = env::file_variable_names_lossy(source);
        let environment_label = selected_environment.map(|path| {
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        });
        ScriptExecutionContext {
            variables,
            cached_responses: cached_responses.clone(),
            known_request_ids,
            file_var_names,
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
        selected_environment: selected_environment.map(Path::to_path_buf),
        script,
        script_context,
    })
}
