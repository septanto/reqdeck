use crate::{
    editor::EditorBuffer,
    env,
    explorer::{self, Entry},
    file_ops::{self, DirTicket, FileTicket},
    fs_safe,
    http::HttpResponse,
    openapi::{ImportPlan, ImportSummary},
    parser,
    response_ref::{CachedResponse, ResponseCache},
    script::{self, OverlayOp, ScriptExecutionContext, ScriptPlan, ScriptVars},
};
use anyhow::{Context, Result, bail};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug)]
pub struct PreparedRequest {
    pub request: parser::Request,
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

/// Resolve a request directly from `.http` source text without requiring an [`EditorBuffer`]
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
    if crate::editor::SyntaxKind::for_path(file_path) != crate::editor::SyntaxKind::Http {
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
    let (resolved, accessed_process_vars) =
        variables.resolve_request_with_responses_tracking(request, file_path, cached_responses)?;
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
        name: block.name.clone(),
        request_id: block.request_id.clone(),
        file_path: file_path.to_path_buf(),
        workspace_root: root.to_path_buf(),
        selected_environment: selected_environment.map(Path::to_path_buf),
        script,
        script_context,
    })
}

/// In-memory session state scoped to the active workspace and selected environment.
///
/// Bundling `selected_environment`, `cached_responses`, `script_vars`, and `generation`
/// guarantees all session-scoped state resets together and invalidates in-flight worker
/// outcomes across environment switches or session clears (preventing ABA races).
#[derive(Default)]
struct SessionState {
    selected_environment: Option<PathBuf>,
    /// In-memory cache of the latest HTTP response per `(file, @name)` request.
    /// Cleared on workspace/environment switch and never persisted to disk.
    cached_responses: ResponseCache,
    /// In-memory session overlay of variables written by scripts (`vars.set` / `vars.unset`).
    /// Shares the exact same lifetime as `cached_responses` and is never persisted to disk.
    script_vars: ScriptVars,
    generation: u64,
}

impl SessionState {
    fn reset(&mut self, selected_environment: Option<PathBuf>) {
        self.selected_environment = selected_environment;
        self.cached_responses.clear();
        self.script_vars.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    fn clear(&mut self) {
        self.cached_responses.clear();
        self.script_vars.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    fn set_environment(&mut self, selected: Option<PathBuf>) {
        if self.selected_environment != selected {
            self.reset(selected);
        }
    }

    fn on_file_renamed(&mut self, from: &Path, to: &Path) -> bool {
        self.cached_responses.rename_file(from, to);
        if self.selected_environment.as_deref() == Some(from) {
            if env::is_env_file_path(to) {
                self.selected_environment = Some(to.to_path_buf());
                return false;
            }
            self.reset(None);
            return true;
        }
        false
    }

    fn on_file_deleted(&mut self, path: &Path) -> bool {
        self.cached_responses.remove_file(path);
        if self.selected_environment.as_deref() == Some(path) {
            self.reset(None);
            return true;
        }
        false
    }

    fn on_dir_renamed(&mut self, from: &Path, to: &Path) -> bool {
        self.cached_responses.rename_dir(from, to);
        if let Some(selected) = self.selected_environment.clone()
            && let Ok(rest) = selected.strip_prefix(from)
        {
            let new_path = to.join(rest);
            if env::is_env_file_path(&new_path) {
                self.selected_environment = Some(new_path);
                return false;
            }
            self.reset(None);
            return true;
        }
        false
    }

    fn on_dir_deleted(&mut self, path: &Path) -> bool {
        self.cached_responses.remove_dir(path);
        if self
            .selected_environment
            .as_ref()
            .is_some_and(|selected| selected.starts_with(path))
        {
            self.reset(None);
            return true;
        }
        false
    }
}

#[derive(Default)]
pub struct Workspace {
    root: Option<PathBuf>,
    tree: Vec<Entry>,
    tree_revision: u64,
    buffer: Option<EditorBuffer>,
    cursor_index: usize,
    environments: Vec<PathBuf>,
    /// Process, env-file, and script-overlay names. Refreshed on open, environment
    /// change, overlay updates, and Refresh. File-level names are added by the editor.
    env_names: Arc<BTreeSet<String>>,
    env_names_ok: bool,
    env_names_error: Option<String>,
    env_names_revision: u64,
    session: SessionState,
}

impl Workspace {
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub fn tree(&self) -> &[Entry] {
        &self.tree
    }

    pub fn tree_revision(&self) -> u64 {
        self.tree_revision
    }

    pub fn buffer(&self) -> Option<&EditorBuffer> {
        self.buffer.as_ref()
    }

    pub fn buffer_mut(&mut self) -> Option<&mut EditorBuffer> {
        self.buffer.as_mut()
    }

    pub fn cursor_index(&self) -> usize {
        self.cursor_index
    }

    pub fn set_cursor_index(&mut self, index: usize) {
        self.cursor_index = index;
    }

    pub fn environments(&self) -> &[PathBuf] {
        &self.environments
    }

    pub fn selected_environment(&self) -> Option<&Path> {
        self.session.selected_environment.as_deref()
    }

    pub fn session_generation(&self) -> u64 {
        self.session.generation
    }

    pub fn env_names(&self) -> Option<&BTreeSet<String>> {
        self.env_names_ok.then_some(self.env_names.as_ref())
    }

    pub fn env_names_arc(&self) -> Option<Arc<BTreeSet<String>>> {
        self.env_names_ok.then(|| Arc::clone(&self.env_names))
    }

    pub fn env_names_revision(&self) -> u64 {
        self.env_names_revision
    }

    pub fn env_names_error(&self) -> Option<&str> {
        self.env_names_error.as_deref()
    }

    pub fn cached_responses(&self) -> &ResponseCache {
        &self.session.cached_responses
    }

    pub fn script_vars(&self) -> &ScriptVars {
        &self.session.script_vars
    }

    /// Store the latest HTTP response for a named (`# @name`) request if and only if
    /// the workspace root and selected environment still match the snapshot taken at
    /// send time. Returns `true` when stored.
    pub fn record_named_response(
        &mut self,
        workspace_root: &Path,
        selected_environment: Option<&Path>,
        file_path: PathBuf,
        request_id: String,
        response: &HttpResponse,
    ) -> bool {
        if self.root.as_deref() != Some(workspace_root)
            || self.session.selected_environment.as_deref() != selected_environment
        {
            return false;
        }
        self.session.cached_responses.insert(
            file_path,
            request_id,
            CachedResponse::from_http(response),
        );
        true
    }

    /// Store the latest HTTP response for a named (`# @name`) request if and only if the
    /// workspace root and monotonic [`Self::session_generation`] still match the send snapshot.
    pub fn record_named_response_in_session(
        &mut self,
        session_generation: u64,
        workspace_root: &Path,
        file_path: PathBuf,
        request_id: String,
        response: &HttpResponse,
    ) -> bool {
        if self.root.as_deref() != Some(workspace_root)
            || self.session.generation != session_generation
        {
            return false;
        }
        self.session.cached_responses.insert(
            file_path,
            request_id,
            CachedResponse::from_http(response),
        );
        true
    }

    /// Apply committed script overlay operations if and only if the workspace root and
    /// selected environment still match the snapshot taken at send time. Refreshes
    /// `env_names` when applied. Returns `Ok(true)` when applied, `Ok(false)` when stale.
    pub fn apply_script_overlay(
        &mut self,
        workspace_root: &Path,
        selected_environment: Option<&Path>,
        ops: &[OverlayOp],
    ) -> Result<bool> {
        if self.root.as_deref() != Some(workspace_root)
            || self.session.selected_environment.as_deref() != selected_environment
        {
            return Ok(false);
        }
        if ops.is_empty() {
            return Ok(true);
        }
        self.session.script_vars.apply(ops)?;
        let _ = self.reload_env_names();
        Ok(true)
    }

    /// Apply committed script overlay operations if and only if the workspace root and
    /// monotonic [`Self::session_generation`] still match the send snapshot.
    pub fn apply_script_overlay_in_session(
        &mut self,
        session_generation: u64,
        workspace_root: &Path,
        ops: &[OverlayOp],
    ) -> Result<bool> {
        if self.root.as_deref() != Some(workspace_root)
            || self.session.generation != session_generation
        {
            return Ok(false);
        }
        if ops.is_empty() {
            return Ok(true);
        }
        self.session.script_vars.apply(ops)?;
        let _ = self.reload_env_names();
        Ok(true)
    }

    pub fn remove_script_var(&mut self, name: &str) -> bool {
        let removed = self.session.script_vars.unset(name);
        if removed {
            let _ = self.reload_env_names();
        }
        removed
    }

    pub fn clear_script_vars(&mut self) {
        if !self.session.script_vars.is_empty() {
            self.session.script_vars.clear();
            self.session.generation = self.session.generation.wrapping_add(1);
            let _ = self.reload_env_names();
        }
    }

    pub fn remove_cached_response(&mut self, file_path: &Path, request_id: &str) -> bool {
        self.session.cached_responses.remove(file_path, request_id)
    }

    pub fn clear_cached_responses(&mut self) {
        self.session.cached_responses.clear();
        self.session.generation = self.session.generation.wrapping_add(1);
    }

    /// Clear all in-memory session state (`cached_responses` and `script_vars`) and
    /// refresh known editor variable names.
    pub fn clear_session_state(&mut self) {
        self.session.clear();
        let _ = self.reload_env_names();
    }

    pub fn open(&mut self, path: &Path) -> Result<()> {
        fs_safe::check_root_safe(path)?;
        let root = path.canonicalize().context("Could not open workspace")?;
        if !root.is_dir() {
            bail!("Workspace must be a folder");
        }
        fs_safe::check_root_safe(&root)?;
        let tree = explorer::scan(&root)?;
        let environments = env::discover(&root)?;
        self.save()?;
        self.root = Some(root);
        self.tree = tree;
        self.tree_revision = self.tree_revision.wrapping_add(1);
        self.buffer = None;
        self.cursor_index = 0;
        self.environments = environments;
        self.session.reset(None);
        // Record any .env.local error in `env_names_error` instead of returning Err after
        // committing the workspace switch (which would desync callers like StateStore/UI).
        let _ = self.reload_env_names();
        Ok(())
    }

    pub fn select(&mut self, path: &Path) -> Result<()> {
        if self
            .buffer
            .as_ref()
            .is_some_and(|buffer| buffer.path() == path)
        {
            return Ok(());
        }
        let root = self.root.as_ref().context("Open a workspace first")?;
        let next = EditorBuffer::load(root, path)?;
        self.save()?;
        self.buffer = Some(next);
        self.cursor_index = 0;
        Ok(())
    }

    pub fn save(&mut self) -> Result<bool> {
        let saved = match (&self.root, &mut self.buffer) {
            (Some(root), Some(buffer)) => buffer.save(root)?,
            _ => false,
        };
        if saved
            && self.buffer.as_ref().is_some_and(|buffer| {
                buffer.path().as_os_str().eq_ignore_ascii_case(".env.local")
                    || self.session.selected_environment.as_deref() == Some(buffer.path())
            })
        {
            // Keep syntax-highlight env names in sync when saving active env files.
            let _ = self.reload_env_names();
        }
        Ok(saved)
    }

    /// Refresh known variable names after editing `.env.local` or session state.
    pub fn save_env_local_secret(&mut self, name: &str, value: &str) -> Result<bool> {
        let root = self.root.clone().context("Open a workspace first")?;
        let editing_env_local = self
            .buffer
            .as_ref()
            .is_some_and(|buffer| buffer.path().as_os_str().eq_ignore_ascii_case(".env.local"));
        if editing_env_local {
            self.save()?;
        }
        let created = crate::auth::upsert_env_local_secret(&root, name, value)?;
        if editing_env_local
            && let Some(path) = self.buffer.as_ref().map(|b| b.path().to_path_buf())
        {
            self.buffer = Some(EditorBuffer::load(&root, &path)?);
        }
        self.refresh()?;
        Ok(created)
    }

    pub fn refresh(&mut self) -> Result<()> {
        if let Some(root) = &self.root {
            let tree = explorer::scan(root)?;
            let environments = env::discover(root)?;
            self.tree = tree;
            self.tree_revision = self.tree_revision.wrapping_add(1);
            self.environments = environments;
            // A missing selected env must not fail the rescan. Sending still errors,
            // and the editor shows the load error instead of painting every placeholder red.
            let _ = self.reload_env_names();
        }
        Ok(())
    }

    pub fn set_environment(&mut self, selected: Option<PathBuf>) -> Result<()> {
        if selected
            .as_ref()
            .is_some_and(|path| !self.environments.contains(path))
        {
            bail!("Environment is not available; refresh the explorer");
        }
        self.save()?;
        self.session.set_environment(selected);
        // Record env-file parse errors in `env_names_error` instead of returning Err after
        // committing the environment switch.
        let _ = self.reload_env_names();
        Ok(())
    }

    /// Disk, process, and script-overlay names. A failed load keeps the previous snapshot
    /// marked unusable so the editor does not paint every placeholder red.
    fn reload_env_names(&mut self) -> Result<()> {
        self.env_names_revision = self.env_names_revision.wrapping_add(1);
        let Some(root) = &self.root else {
            self.env_names = Arc::new(BTreeSet::new());
            self.env_names_ok = true;
            self.env_names_error = None;
            return Ok(());
        };
        match env::known_names_with_overlay(
            root,
            self.session.selected_environment.as_deref(),
            "",
            self.session.script_vars.keys(),
        ) {
            Ok(names) => {
                self.env_names = Arc::new(names);
                self.env_names_ok = true;
                self.env_names_error = None;
                Ok(())
            }
            Err(error) => {
                self.env_names_ok = false;
                self.env_names_error = Some(format!("{error:#}"));
                Err(error)
            }
        }
    }

    pub fn environment_label(&self) -> String {
        self.session
            .selected_environment
            .as_ref()
            .map(|path| {
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .unwrap_or_else(|| "None".into())
    }

    pub fn prepare_request(&mut self) -> Result<PreparedRequest> {
        self.prepare_request_with_scripts(true)
    }

    pub fn prepare_request_with_scripts(&mut self, load_scripts: bool) -> Result<PreparedRequest> {
        let cursor = self.cursor_index;
        self.prepare_request_with(load_scripts, |text, blocks| {
            let line = parser::cursor_line(text, cursor);
            parser::block_at_cursor(blocks, line).context("No request under the cursor")
        })
    }

    pub fn prepare_request_by_index(&mut self, block_index: usize) -> Result<PreparedRequest> {
        self.prepare_request_by_index_with_scripts(block_index, true)
    }

    pub fn prepare_request_by_index_with_scripts(
        &mut self,
        block_index: usize,
        load_scripts: bool,
    ) -> Result<PreparedRequest> {
        self.prepare_request_with(load_scripts, |_text, blocks| {
            blocks
                .get(block_index)
                .with_context(|| format!("Request #{} does not exist", block_index + 1))
        })
    }

    fn prepare_request_with<F>(&mut self, load_scripts: bool, select: F) -> Result<PreparedRequest>
    where
        F: for<'a> FnOnce(&'a str, &'a [parser::RequestBlock]) -> Result<&'a parser::RequestBlock>,
    {
        let buffer = self.buffer.as_ref().context("Select a .http file first")?;
        if buffer.syntax_kind() != crate::editor::SyntaxKind::Http {
            bail!("Requests can only be sent from .http files");
        }
        self.save()?;
        let buffer = self.buffer.as_ref().unwrap();
        let root = self.root.as_ref().unwrap();
        prepare_request_from_source(
            SourceRequestContext {
                root,
                selected_environment: self.session.selected_environment.as_deref(),
                file_path: buffer.path(),
                source: buffer.text(),
                cached_responses: &self.session.cached_responses,
                script_vars: &self.session.script_vars,
                load_scripts,
            },
            select,
        )
    }

    /// Autosave the open buffer and prepare a request from another `.http` file in the
    /// workspace (used when re-running a paired `.http` request from an open `.http.js`
    /// sidecar). Selects `target_index` when present, falling back to block `0`, and
    /// invokes `on_selected` with the chosen `(index, block)` before resolving variables.
    pub fn prepare_request_in_file(
        &mut self,
        http_path: &Path,
        target_index: usize,
        load_scripts: bool,
        on_selected: impl FnOnce(usize, &parser::RequestBlock),
    ) -> Result<(PreparedRequest, usize)> {
        let root = self.root.clone().context("Open a workspace first")?;
        self.save()?;
        let full_http = fs_safe::resolve_regular_no_symlinks(&root, http_path)?
            .with_context(|| format!("Paired file {} does not exist", http_path.display()))?;
        let source = fs_safe::read_utf8_bounded(
            &full_http,
            fs_safe::MAX_TEXT_FILE_BYTES,
            &http_path.display().to_string(),
            "8 MiB editable text file limit",
        )?;
        let mut chosen_index = 0usize;
        let prepared = prepare_request_from_source(
            SourceRequestContext {
                root: &root,
                selected_environment: self.session.selected_environment.as_deref(),
                file_path: http_path,
                source: &source,
                cached_responses: &self.session.cached_responses,
                script_vars: &self.session.script_vars,
                load_scripts,
            },
            |_text, blocks| {
                let (idx, block) = blocks
                    .get(target_index)
                    .map(|b| (target_index, b))
                    .or_else(|| blocks.first().map(|b| (0, b)))
                    .context("No request found in paired .http file")?;
                chosen_index = idx;
                on_selected(idx, block);
                Ok(block)
            },
        )?;
        Ok((prepared, chosen_index))
    }

    /// Scaffold and create a `<http_path>.js` sidecar pre-populated with any `# @name`
    /// request IDs found in the open buffer for `http_path`, then open the new sidecar.
    pub fn create_sidecar_for_http(
        &mut self,
        http_path: &Path,
    ) -> Result<(PathBuf, Option<String>)> {
        let sidecar = script::discover::sidecar_path(http_path);
        let request_ids: Vec<String> = self
            .buffer
            .as_ref()
            .filter(|buf| buf.path() == http_path)
            .map(|buf| {
                parser::parse(buf.text())
                    .into_iter()
                    .filter_map(|block| block.request_id)
                    .collect()
            })
            .unwrap_or_default();
        let scaffold = script::discover::scaffold_sidecar(http_path, &request_ids);
        let warning = self.create_file_with_contents(&sidecar, &scaffold)?;
        Ok((sidecar, warning))
    }

    /// Save before taking a confirmation snapshot; a failed save never opens a
    /// destructive dialog, and clean but externally changed buffers are protected.
    pub fn prepare_file_action(&mut self, path: &Path) -> Result<FileTicket> {
        let root = self.root.clone().context("Open a workspace first")?;
        file_ops::ticket(&root, path)?;
        self.save()?;
        if let Some(buffer) = &self.buffer
            && buffer.path() == path
        {
            buffer.ensure_unchanged(&root)?;
        }
        file_ops::ticket(&root, path)
    }

    fn refresh_warning(&mut self, success: &str) -> Option<String> {
        self.refresh()
            .err()
            .map(|error| format!("{success}, but explorer refresh failed: {error:#}"))
    }

    pub fn create_file(&mut self, path: &Path) -> Result<Option<String>> {
        self.create_file_with_contents(path, "")
    }

    pub fn create_file_with_contents(
        &mut self,
        path: &Path,
        contents: &str,
    ) -> Result<Option<String>> {
        let root = self.root.clone().context("Open a workspace first")?;
        file_ops::check_destination(&root, path)?;
        self.save()?;
        if contents.is_empty() {
            file_ops::create(&root, path)?;
        } else {
            file_ops::write_new_batch(&root, &[(path, contents)])?;
        }
        let load_warning = match EditorBuffer::load(&root, path) {
            Ok(buffer) => {
                self.buffer = Some(buffer);
                self.cursor_index = 0;
                None
            }
            Err(error) => Some(format!("File created, but could not open it: {error:#}")),
        };
        Ok(load_warning.or(self.refresh_warning("File created")))
    }

    pub fn rename_file(
        &mut self,
        ticket: &FileTicket,
        destination: &Path,
    ) -> Result<Option<String>> {
        let root = self.root.clone().context("Open a workspace first")?;
        if ticket.path != destination {
            file_ops::check_destination(&root, destination)?;
        }
        file_ops::check_ticket(&root, ticket)?;
        self.save()?;
        let active = self
            .buffer
            .as_ref()
            .is_some_and(|buffer| buffer.path() == ticket.path);
        let current_ticket = if active {
            self.buffer.as_ref().unwrap().ensure_unchanged(&root)?;
            file_ops::ticket(&root, &ticket.path)?
        } else {
            ticket.clone()
        };
        file_ops::rename(&root, &current_ticket, destination)?;
        if active {
            self.buffer
                .as_mut()
                .unwrap()
                .set_path(destination.to_path_buf());
        }
        if self.session.on_file_renamed(&ticket.path, destination) {
            let _ = self.reload_env_names();
        }
        Ok(self.refresh_warning("File renamed"))
    }

    pub fn delete_file(&mut self, ticket: &FileTicket) -> Result<Option<String>> {
        let root = self.root.clone().context("Open a workspace first")?;
        file_ops::check_ticket(&root, ticket)?;
        self.save()?;
        let active = self
            .buffer
            .as_ref()
            .is_some_and(|buffer| buffer.path() == ticket.path);
        let current_ticket = if active {
            self.buffer.as_ref().unwrap().ensure_unchanged(&root)?;
            file_ops::ticket(&root, &ticket.path)?
        } else {
            ticket.clone()
        };
        file_ops::delete(&root, &current_ticket)?;
        if active {
            self.buffer = None;
            self.cursor_index = 0;
        }
        if self.session.on_file_deleted(&ticket.path) {
            let _ = self.reload_env_names();
        }
        Ok(self.refresh_warning("File deleted"))
    }

    pub fn prepare_dir_action(&mut self, path: &Path) -> Result<DirTicket> {
        let root = self.root.clone().context("Open a workspace first")?;
        file_ops::dir_ticket(&root, path)?;
        self.save()?;
        if let Some(buffer) = &self.buffer
            && buffer.path().starts_with(path)
        {
            buffer.ensure_unchanged(&root)?;
        }
        file_ops::dir_ticket(&root, path)
    }

    pub fn create_dir(&mut self, path: &Path) -> Result<Option<String>> {
        let root = self.root.clone().context("Open a workspace first")?;
        file_ops::check_destination(&root, path)?;
        self.save()?;
        file_ops::create_dir(&root, path)?;
        Ok(self.refresh_warning("Folder created"))
    }

    pub fn rename_dir(&mut self, ticket: &DirTicket, destination: &Path) -> Result<Option<String>> {
        let root = self.root.clone().context("Open a workspace first")?;
        if ticket.path != destination {
            file_ops::check_destination(&root, destination)?;
        }
        file_ops::check_dir_ticket(&root, ticket)?;
        self.save()?;
        if let Some(buffer) = &self.buffer
            && buffer.path().starts_with(&ticket.path)
        {
            buffer.ensure_unchanged(&root)?;
        }
        let current = file_ops::dir_ticket(&root, &ticket.path)?;
        file_ops::rename_dir(&root, &current, destination)?;
        if let Some(buffer) = &mut self.buffer
            && let Ok(rest) = buffer.path().strip_prefix(&ticket.path)
        {
            let next_path = destination.join(rest);
            buffer.set_path(next_path);
        }
        if self.session.on_dir_renamed(&ticket.path, destination) {
            let _ = self.reload_env_names();
        }
        Ok(self.refresh_warning("Folder renamed"))
    }

    pub fn delete_dir(&mut self, ticket: &DirTicket) -> Result<Option<String>> {
        let root = self.root.clone().context("Open a workspace first")?;
        file_ops::check_dir_ticket(&root, ticket)?;
        self.save()?;
        if let Some(buffer) = &self.buffer
            && buffer.path().starts_with(&ticket.path)
        {
            buffer.ensure_unchanged(&root)?;
        }
        let current = file_ops::dir_ticket(&root, &ticket.path)?;
        file_ops::delete_dir(&root, &current)?;
        if self
            .buffer
            .as_ref()
            .is_some_and(|buffer| buffer.path().starts_with(&ticket.path))
        {
            self.buffer = None;
            self.cursor_index = 0;
        }
        if self.session.on_dir_deleted(&ticket.path) {
            let _ = self.reload_env_names();
        }
        Ok(self.refresh_warning("Folder deleted"))
    }

    /// Pre-flight check all planned import destinations against the current workspace.
    pub fn validate_import_plan(&self, plan: &ImportPlan) -> Vec<(PathBuf, String)> {
        let Some(root) = &self.root else {
            return vec![(PathBuf::new(), "Open a workspace first".into())];
        };
        if plan.files.is_empty() {
            return vec![(PathBuf::new(), "No files to import".into())];
        }
        let paths: Vec<&Path> = plan.files.iter().map(|f| f.path.as_path()).collect();
        file_ops::validate_new_batch(root, &paths)
    }

    /// Autosave the current buffer, validate and write all files in `plan`, refresh
    /// the workspace tree/environments, open the first `.http` file, and auto-select
    /// the generated `env/*.env` file only if no environment is currently selected.
    pub fn import_openapi(&mut self, plan: &ImportPlan) -> Result<ImportSummary> {
        let root = self.root.clone().context("Open a workspace first")?;
        if plan.files.is_empty() {
            bail!("Nothing to import from this OpenAPI specification");
        }
        let errors = self.validate_import_plan(plan);
        if let Some((_, first)) = errors.first() {
            bail!("{first}");
        }
        self.save()?;

        let batch: Vec<(&Path, &str)> = plan
            .files
            .iter()
            .map(|f| (f.path.as_path(), f.contents.as_str()))
            .collect();
        file_ops::write_new_batch(&root, &batch)?;

        let refresh_warning = self.refresh_warning("Import completed");

        let first_http_file = plan
            .files
            .iter()
            .find(|f| !f.is_env)
            .map(|f| f.path.clone());
        let env_file = plan.files.iter().find(|f| f.is_env).map(|f| f.path.clone());
        let http_file_count = plan.files.iter().filter(|f| !f.is_env).count();

        let load_warning = if let Some(first_path) = &first_http_file {
            match EditorBuffer::load(&root, first_path) {
                Ok(buffer) => {
                    self.buffer = Some(buffer);
                    self.cursor_index = 0;
                    None
                }
                Err(error) => Some(format!(
                    "Imported files, but could not open {}: {error:#}",
                    first_path.display()
                )),
            }
        } else {
            None
        };

        if self.session.selected_environment.is_none()
            && let Some(env_path) = &env_file
            && self.environments.contains(env_path)
        {
            self.session.reset(Some(env_path.clone()));
            let _ = self.reload_env_names();
        }

        Ok(ImportSummary {
            endpoint_count: plan.endpoint_count,
            http_file_count,
            env_file,
            first_http_file,
            warning: load_warning.or(refresh_warning),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn workspace() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.http"), "GET /a\n").unwrap();
        fs::write(dir.path().join("b.http"), "GET /b\n").unwrap();
        let mut workspace = Workspace::default();
        workspace.open(dir.path()).unwrap();
        workspace.select(Path::new("a.http")).unwrap();
        (dir, workspace)
    }

    #[test]
    fn switching_files_saves_the_previous_buffer() {
        let (dir, mut workspace) = workspace();
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .set_text("POST /changed\n");
        workspace.select(Path::new("b.http")).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            "POST /changed\n"
        );
        assert_eq!(workspace.buffer.as_ref().unwrap().text(), "GET /b\n");
    }

    #[test]
    fn switching_workspaces_saves_and_clears_the_buffer() {
        let (dir, mut workspace) = workspace();
        let next = tempfile::tempdir().unwrap();
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .set_text("POST /changed\n");
        workspace.open(next.path()).unwrap();
        assert!(workspace.buffer.is_none());
        assert_eq!(
            workspace.root.as_deref(),
            Some(next.path().canonicalize().unwrap().as_path())
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            "POST /changed\n"
        );
    }

    #[test]
    fn failed_save_blocks_file_and_workspace_switches() {
        let (dir, mut workspace) = workspace();
        let next = tempfile::tempdir().unwrap();
        workspace.buffer.as_mut().unwrap().set_text("POST /mine\n");
        fs::write(dir.path().join("a.http"), "GET /external\n").unwrap();
        assert!(workspace.select(Path::new("b.http")).is_err());
        assert!(workspace.open(next.path()).is_err());
        assert_eq!(
            workspace.root.as_deref(),
            Some(dir.path().canonicalize().unwrap().as_path())
        );
        assert_eq!(
            workspace.buffer.as_ref().unwrap().path(),
            Path::new("a.http")
        );
        assert_eq!(workspace.buffer.as_ref().unwrap().text(), "POST /mine\n");
    }

    #[test]
    fn failed_load_preserves_the_current_buffer() {
        let (_dir, mut workspace) = workspace();
        workspace.buffer.as_mut().unwrap().set_text("POST /mine\n");
        assert!(workspace.select(Path::new("missing.http")).is_err());
        assert_eq!(workspace.buffer.as_ref().unwrap().text(), "POST /mine\n");
        assert!(workspace.buffer.as_ref().unwrap().is_dirty());
    }

    #[test]
    fn preparing_request_saves_and_selects_the_block_under_cursor() {
        let (dir, mut workspace) = workspace();
        let text = "### First\nGET http://localhost/first\n\n### Second\nPOST http://localhost/second\nContent-Type: text/plain\n\nhello\n";
        workspace.buffer.as_mut().unwrap().set_text(text);
        workspace.cursor_index = text.find("POST").unwrap();
        let prepared = workspace.prepare_request().unwrap();
        assert_eq!(prepared.request.method, "POST");
        assert_eq!(prepared.request.body.as_deref(), Some("hello\n"));
        assert_eq!(prepared.name, "Second");
        assert_eq!(fs::read_to_string(dir.path().join("a.http")).unwrap(), text);
        assert!(!workspace.buffer.as_ref().unwrap().is_dirty());
    }

    #[test]
    fn rejects_non_http_files_and_cursor_outside_requests() {
        let (dir, mut workspace) = workspace();
        fs::write(dir.path().join("notes.txt"), "GET http://localhost").unwrap();
        workspace.select(Path::new("notes.txt")).unwrap();
        assert!(workspace.prepare_request().is_err());
        workspace.select(Path::new("a.http")).unwrap();
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .set_text("# preamble\n### request\nGET http://localhost");
        assert!(workspace.prepare_request().is_err());
        workspace.cursor_index = "# preamble\n".len();
        assert!(workspace.prepare_request().is_ok());
    }

    #[test]
    fn request_resolution_uses_selected_env_and_never_saves_expanded_secrets() {
        let (dir, mut workspace) = workspace();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(
            dir.path().join("env/dev.env"),
            "baseUrl=http://dev\nvalue=env\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("env/prod.env"),
            "baseUrl=http://prod\nvalue=prod\n",
        )
        .unwrap();
        fs::write(
            dir.path().join(".env.local"),
            "token=private-secret\nvalue=local\n",
        )
        .unwrap();
        workspace.refresh().unwrap();
        let source = "@value = file\n### Test\nPOST {{baseUrl}}/users\nAuthorization: Bearer {{token}}\nContent-Type: text/plain\n\n{{value}}\n";
        workspace.buffer.as_mut().unwrap().set_text(source);
        workspace.cursor_index = source.find("POST").unwrap();
        workspace
            .set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        let prepared = workspace.prepare_request().unwrap();
        assert_eq!(prepared.request.url, "http://dev/users");
        assert_eq!(prepared.request.headers[0].1, "Bearer private-secret");
        assert_eq!(prepared.request.body.as_deref(), Some("file\n"));
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            source
        );
        assert_eq!(workspace.buffer.as_ref().unwrap().text(), source);
        workspace
            .set_environment(Some(PathBuf::from("env/prod.env")))
            .unwrap();
        assert_eq!(
            workspace.prepare_request().unwrap().request.url,
            "http://prod/users"
        );
        fs::remove_file(dir.path().join("env/prod.env")).unwrap();
        workspace.refresh().unwrap();
        assert_eq!(workspace.environment_label(), "prod");
        assert!(workspace.prepare_request().is_err());
        let next = tempfile::tempdir().unwrap();
        workspace.open(next.path()).unwrap();
        assert!(workspace.selected_environment().is_none());
        assert!(workspace.environments.is_empty());
    }

    #[test]
    fn failed_save_blocks_environment_switch() {
        let (dir, mut workspace) = workspace();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "baseUrl=http://dev").unwrap();
        workspace.refresh().unwrap();
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .set_text("GET http://mine");
        fs::write(dir.path().join("a.http"), "external").unwrap();
        assert!(
            workspace
                .set_environment(Some(PathBuf::from("env/dev.env")))
                .is_err()
        );
        assert!(workspace.selected_environment().is_none());
    }

    #[test]
    fn create_autosaves_and_opens_empty_file_and_refreshes_tree() {
        let (dir, mut workspace) = workspace();
        fs::create_dir(dir.path().join("auth")).unwrap();
        workspace.buffer.as_mut().unwrap().set_text("POST /saved\n");
        workspace.create_file(Path::new("auth/new.http")).unwrap();
        let buffer = workspace.buffer.as_ref().unwrap();
        assert_eq!(buffer.path(), Path::new("auth/new.http"));
        assert!(buffer.text().is_empty());
        assert!(!buffer.is_dirty());
        assert_eq!(workspace.cursor_index, 0);
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            "POST /saved\n"
        );
        assert!(explorer::file_paths(&workspace.tree).contains(&PathBuf::from("auth/new.http")));
    }

    #[test]
    fn create_conflict_and_save_failure_do_not_create_or_switch() {
        let (dir, mut workspace) = workspace();
        workspace.buffer.as_mut().unwrap().set_text("POST /mine\n");
        assert!(workspace.create_file(Path::new("b.http")).is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            "GET /a\n"
        );
        fs::write(dir.path().join("a.http"), "external").unwrap();
        assert!(workspace.create_file(Path::new("new.http")).is_err());
        assert!(!dir.path().join("new.http").exists());
        assert_eq!(
            workspace.buffer.as_ref().unwrap().path(),
            Path::new("a.http")
        );
        assert_eq!(workspace.buffer.as_ref().unwrap().text(), "POST /mine\n");
    }

    #[test]
    fn renaming_active_file_preserves_buffer_cursor_and_line_endings() {
        let (dir, mut workspace) = workspace();
        fs::write(dir.path().join("a.http"), "GET /a\r\n").unwrap();
        workspace.buffer = Some(EditorBuffer::load(dir.path(), Path::new("a.http")).unwrap());
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .set_text("POST /changed\n");
        workspace.cursor_index = 5;
        fs::create_dir(dir.path().join("auth")).unwrap();
        let ticket = workspace.prepare_file_action(Path::new("a.http")).unwrap();
        workspace
            .rename_file(&ticket, Path::new("auth/renamed.http"))
            .unwrap();
        assert!(!dir.path().join("a.http").exists());
        assert_eq!(
            workspace.buffer.as_ref().unwrap().path(),
            Path::new("auth/renamed.http")
        );
        assert_eq!(workspace.buffer.as_ref().unwrap().text(), "POST /changed\n");
        assert_eq!(workspace.cursor_index, 5);
        assert_eq!(
            fs::read_to_string(dir.path().join("auth/renamed.http")).unwrap(),
            "POST /changed\r\n"
        );
        workspace.buffer.as_mut().unwrap().set_text("GET /again\n");
        workspace.save().unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("auth/renamed.http")).unwrap(),
            "GET /again\r\n"
        );
    }

    #[test]
    fn renaming_another_file_preserves_current_buffer_and_conflicts_do_not_overwrite() {
        let (dir, mut workspace) = workspace();
        let ticket = workspace.prepare_file_action(Path::new("b.http")).unwrap();
        assert!(workspace.rename_file(&ticket, Path::new("a.http")).is_err());
        workspace
            .rename_file(&ticket, Path::new("renamed.http"))
            .unwrap();
        assert_eq!(
            workspace.buffer.as_ref().unwrap().path(),
            Path::new("a.http")
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("renamed.http")).unwrap(),
            "GET /b\n"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            "GET /a\n"
        );
    }

    #[test]
    fn delete_clears_only_the_deleted_active_buffer_and_refreshes_tree() {
        let (dir, mut workspace) = workspace();
        let other = workspace.prepare_file_action(Path::new("b.http")).unwrap();
        workspace.delete_file(&other).unwrap();
        assert_eq!(
            workspace.buffer.as_ref().unwrap().path(),
            Path::new("a.http")
        );
        let active = workspace.prepare_file_action(Path::new("a.http")).unwrap();
        workspace.delete_file(&active).unwrap();
        assert!(workspace.buffer.is_none());
        assert_eq!(workspace.cursor_index, 0);
        assert!(explorer::file_paths(&workspace.tree).is_empty());
        assert!(!dir.path().join("a.http").exists());
        assert!(!dir.path().join("b.http").exists());
    }

    #[test]
    fn renamed_selected_environment_follows_new_path_and_delete_clears_selection() {
        let (dir, mut workspace) = workspace();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "baseUrl=http://dev").unwrap();
        workspace.refresh().unwrap();
        workspace
            .set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        let ticket = workspace
            .prepare_file_action(Path::new("env/dev.env"))
            .unwrap();
        workspace
            .rename_file(&ticket, Path::new("env/qa.env"))
            .unwrap();
        assert_eq!(
            workspace.selected_environment(),
            Some(Path::new("env/qa.env"))
        );
        assert_eq!(workspace.environments, [PathBuf::from("env/qa.env")]);
        let ticket = workspace
            .prepare_file_action(Path::new("env/qa.env"))
            .unwrap();
        workspace.delete_file(&ticket).unwrap();
        assert!(workspace.selected_environment().is_none());
        assert!(workspace.environments.is_empty());
    }

    #[test]
    fn completed_mutation_is_not_reported_as_failed_when_refresh_fails() {
        let (dir, mut workspace) = workspace();
        let warning = workspace.create_file(Path::new("env")).unwrap();
        assert!(
            warning
                .as_ref()
                .unwrap()
                .contains("File created, but explorer refresh failed")
        );
        assert!(dir.path().join("env").is_file());
        assert_eq!(workspace.buffer.as_ref().unwrap().path(), Path::new("env"));
    }

    #[test]
    fn renaming_env_folder_clears_selection_and_retargets_the_open_buffer() {
        let (dir, mut workspace) = workspace();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "baseUrl=http://dev\n").unwrap();
        workspace.refresh().unwrap();
        workspace.select(Path::new("env/dev.env")).unwrap();
        workspace
            .set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .set_text("baseUrl=http://edited\n");
        let ticket = workspace.prepare_dir_action(Path::new("env")).unwrap();
        workspace.rename_dir(&ticket, Path::new("config")).unwrap();
        assert!(workspace.selected_environment().is_none());
        assert_eq!(
            workspace.buffer.as_ref().unwrap().path(),
            Path::new("config/dev.env")
        );
        assert_eq!(
            workspace.buffer.as_ref().unwrap().text(),
            "baseUrl=http://edited\n"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("config/dev.env")).unwrap(),
            "baseUrl=http://edited\n"
        );
        assert!(!dir.path().join("env").exists());
    }

    #[test]
    fn renaming_an_unrelated_folder_keeps_the_selected_environment() {
        let (dir, mut workspace) = workspace();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::create_dir(dir.path().join("notes")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "baseUrl=http://dev\n").unwrap();
        workspace.refresh().unwrap();
        workspace
            .set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        let ticket = workspace.prepare_dir_action(Path::new("notes")).unwrap();
        workspace.rename_dir(&ticket, Path::new("docs")).unwrap();
        assert_eq!(
            workspace.selected_environment(),
            Some(Path::new("env/dev.env"))
        );
        assert!(dir.path().join("docs").is_dir());
    }

    #[test]
    fn import_openapi_autosaves_creates_files_opens_first_and_auto_selects_env_only_when_none() {
        let (dir, mut workspace) = workspace();
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .set_text("POST /saved-before-import\n");

        let yaml = r#"
openapi: 3.0.3
info:
  title: Petstore
  version: 1.0.0
servers:
  - url: https://api.petstore.test
paths:
  /pets:
    get:
      tags: [Pets]
      summary: List pets
      responses:
        '200':
          description: ok
"#;
        let spec = crate::openapi::load_spec_str(yaml, None, false).unwrap();
        let plan =
            crate::openapi::plan_import(&spec, &crate::openapi::default_options(&spec)).unwrap();

        let summary = workspace.import_openapi(&plan).unwrap();
        assert_eq!(summary.endpoint_count, 1);
        assert_eq!(summary.http_file_count, 1);
        assert_eq!(
            summary.env_file.as_deref(),
            Some(Path::new("env/petstore.env"))
        );
        assert_eq!(
            summary.first_http_file.as_deref(),
            Some(Path::new("petstore/pets.http"))
        );
        assert!(summary.warning.is_none());

        // Previous buffer was autosaved.
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            "POST /saved-before-import\n"
        );
        // First generated .http file is now open.
        assert_eq!(
            workspace.buffer.as_ref().unwrap().path(),
            Path::new("petstore/pets.http")
        );
        // env/ was created and auto-selected because selection was None.
        assert_eq!(
            workspace.selected_environment(),
            Some(Path::new("env/petstore.env"))
        );
        assert!(
            explorer::file_paths(&workspace.tree).contains(&PathBuf::from("petstore/pets.http"))
        );

        // Importing a second spec into another folder keeps the already-selected environment untouched.
        let mut second_opts = crate::openapi::default_options(&spec);
        second_opts.target_folder = PathBuf::from("petstore-v2");
        second_opts.env_path = PathBuf::from("env/petstore-v2.env");
        let second_plan = crate::openapi::plan_import(&spec, &second_opts).unwrap();
        workspace.import_openapi(&second_plan).unwrap();
        assert_eq!(
            workspace.selected_environment(),
            Some(Path::new("env/petstore.env"))
        );
    }

    #[test]
    fn import_openapi_blocks_on_failed_autosave_and_existing_file_collision() {
        let (dir, mut workspace) = workspace();
        workspace.buffer.as_mut().unwrap().set_text("POST /mine\n");
        fs::write(dir.path().join("a.http"), "external").unwrap();

        let yaml = "openapi: 3.0.3\ninfo:\n  title: Demo\n  version: 1.0\npaths:\n  /x:\n    get:\n      responses:\n        '200':\n          description: ok\n";
        let spec = crate::openapi::load_spec_str(yaml, None, false).unwrap();
        let plan =
            crate::openapi::plan_import(&spec, &crate::openapi::default_options(&spec)).unwrap();

        assert!(workspace.import_openapi(&plan).is_err());
        assert!(!dir.path().join("demo").exists());
        assert!(!dir.path().join("env").exists());
        assert_eq!(
            workspace.buffer.as_ref().unwrap().path(),
            Path::new("a.http")
        );

        // Now fix buffer and create a collision on the target file.
        workspace.buffer = None;
        fs::create_dir(dir.path().join("demo")).unwrap();
        fs::write(dir.path().join("demo/default.http"), "keep").unwrap();
        assert!(!workspace.validate_import_plan(&plan).is_empty());
        assert!(workspace.import_openapi(&plan).is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join("demo/default.http")).unwrap(),
            "keep"
        );
        assert!(!dir.path().join("env/demo.env").exists());
    }

    #[test]
    fn prepare_request_by_index_autosaves_resolves_vars_and_isolates_neighbors() {
        let (dir, mut workspace) = workspace();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "baseUrl=http://dev.test\n").unwrap();
        workspace.refresh().unwrap();
        workspace
            .set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();

        let source = "@id = 42\n\n### Broken\nGET\n\n### Target\nPOST {{baseUrl}}/items/{{id}}\nX-Test: yes\n\nhello\n";
        workspace.buffer.as_mut().unwrap().set_text(source);
        // Cursor sits in the preamble (outside any request block).
        workspace.cursor_index = 0;

        let prepared = workspace.prepare_request_by_index(1).unwrap();
        assert_eq!(prepared.name, "Target");
        assert_eq!(prepared.request.method, "POST");
        assert_eq!(prepared.request.url, "http://dev.test/items/42");
        assert_eq!(prepared.request.body.as_deref(), Some("hello\n"));
        // Autosaved before returning.
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            source
        );
        assert!(!workspace.buffer.as_ref().unwrap().is_dirty());

        // Malformed target fails cleanly, out-of-range index fails cleanly.
        assert!(workspace.prepare_request_by_index(0).is_err());
        assert!(workspace.prepare_request_by_index(2).is_err());

        // Non-.http files are rejected.
        fs::write(dir.path().join("notes.txt"), "GET http://localhost").unwrap();
        workspace.select(Path::new("notes.txt")).unwrap();
        assert!(workspace.prepare_request_by_index(0).is_err());
    }

    #[test]
    fn named_response_cache_resolves_cross_file_and_clears_on_env_or_workspace_switch() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::create_dir(dir.path().join("auth")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "baseUrl=http://dev.test\n").unwrap();
        fs::write(
            dir.path().join("env/prod.env"),
            "baseUrl=http://prod.test\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("auth/login.http"),
            "### get token\n# @name getToken\nPOST {{baseUrl}}/token\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("users.http"),
            "@token = {{auth/login.http#getToken.response.body.access_token}}\n\n### List users\nGET {{baseUrl}}/users\nAuthorization: Bearer {{token}}\n",
        )
        .unwrap();

        let mut workspace = Workspace::default();
        workspace.open(dir.path()).unwrap();
        workspace
            .set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();

        // Before running getToken, users.http fails with a clear message.
        workspace.select(Path::new("users.http")).unwrap();
        let err = format!("{:#}", workspace.prepare_request_by_index(0).unwrap_err());
        assert!(
            err.contains("'getToken' in auth/login.http has not been run yet"),
            "{err}"
        );

        // Prepare getToken and record its response.
        workspace.select(Path::new("auth/login.http")).unwrap();
        let login = workspace.prepare_request_by_index(0).unwrap();
        assert_eq!(login.request_id.as_deref(), Some("getToken"));
        let fake_response = HttpResponse {
            status: 200,
            reason: "OK".into(),
            url: login.request.url.clone(),
            elapsed: std::time::Duration::ZERO,
            headers: vec![],
            body: br#"{"access_token":"dev-jwt-123"}"#.to_vec(),
            pretty_json: None,
            json_tree: None,
            format: crate::response_format::ResponseFormat::Plain,
            prepared: None,
            oauth2_token: None,
        };
        assert!(workspace.record_named_response(
            &login.workspace_root,
            login.selected_environment.as_deref(),
            login.file_path.clone(),
            login.request_id.clone().unwrap(),
            &fake_response,
        ));

        // Now users.http resolves Authorization: Bearer dev-jwt-123.
        workspace.select(Path::new("users.http")).unwrap();
        let users = workspace.prepare_request_by_index(0).unwrap();
        assert_eq!(
            users.request.headers,
            [("Authorization".into(), "Bearer dev-jwt-123".into())]
        );

        // Renaming auth/login.http re-keys the cache entry.
        let ticket = workspace
            .prepare_file_action(Path::new("auth/login.http"))
            .unwrap();
        workspace
            .rename_file(&ticket, Path::new("auth/token.http"))
            .unwrap();
        assert!(
            workspace
                .cached_responses()
                .contains(Path::new("auth/token.http"), "getToken")
        );

        // Switching environment clears the cache and rejects stale in-flight responses.
        workspace
            .set_environment(Some(PathBuf::from("env/prod.env")))
            .unwrap();
        assert!(workspace.cached_responses().is_empty());
        assert!(!workspace.record_named_response(
            &login.workspace_root,
            login.selected_environment.as_deref(),
            login.file_path.clone(),
            login.request_id.clone().unwrap(),
            &fake_response,
        ));
        assert!(workspace.cached_responses().is_empty());

        // Switching workspace clears the cache and rejects stale in-flight responses.
        assert!(workspace.record_named_response(
            &login.workspace_root,
            Some(Path::new("env/prod.env")),
            PathBuf::from("auth/token.http"),
            "getToken".into(),
            &fake_response,
        ));
        assert_eq!(workspace.cached_responses().len(), 1);
        let other = tempfile::tempdir().unwrap();
        workspace.open(other.path()).unwrap();
        assert!(workspace.cached_responses().is_empty());
        assert!(!workspace.record_named_response(
            &login.workspace_root,
            Some(Path::new("env/prod.env")),
            PathBuf::from("auth/token.http"),
            "getToken".into(),
            &fake_response,
        ));
    }

    #[test]
    fn saving_active_env_file_refreshes_env_names() {
        let (dir, mut workspace) = workspace();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "baseUrl=http://dev\n").unwrap();
        workspace.refresh().unwrap();
        workspace
            .set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        assert!(workspace.env_names().unwrap().contains("baseUrl"));
        assert!(!workspace.env_names().unwrap().contains("newKey"));

        workspace.select(Path::new("env/dev.env")).unwrap();
        workspace
            .buffer_mut()
            .unwrap()
            .set_text("baseUrl=http://dev\nnewKey=hello\n");
        assert!(workspace.save().unwrap());
        assert!(workspace.env_names().unwrap().contains("newKey"));
    }

    #[test]
    fn prepare_request_attaches_sidecar_only_when_enabled() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("plain.http"),
            "GET http://localhost/plain\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("users.http"),
            "GET http://localhost/users\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("users.http.js"),
            "// @timeout 750\nbeforeEach(() => {});\n",
        )
        .unwrap();

        let mut workspace = Workspace::default();
        workspace.open(dir.path()).unwrap();

        workspace.select(Path::new("plain.http")).unwrap();
        assert!(workspace.prepare_request().unwrap().script.is_none());

        workspace.select(Path::new("users.http")).unwrap();
        let with_script = workspace.prepare_request().unwrap();
        #[cfg(feature = "scripting")]
        {
            let plan = with_script.script.expect("sidecar plan should attach");
            assert_eq!(plan.path, PathBuf::from("users.http.js"));
            assert_eq!(plan.limits.timeout, std::time::Duration::from_millis(750));

            // Disabling scripts bypasses sidecar loading and validation even for invalid sidecars.
            fs::write(dir.path().join("users.http.js"), [0xff, 0xfe]).unwrap();
            assert!(workspace.prepare_request().is_err());
            assert!(
                workspace
                    .prepare_request_with_scripts(false)
                    .unwrap()
                    .script
                    .is_none()
            );
        }
        #[cfg(not(feature = "scripting"))]
        {
            assert!(with_script.script.is_none());
            fs::write(dir.path().join("users.http.js"), [0xff, 0xfe]).unwrap();
            assert!(workspace.prepare_request().unwrap().script.is_none());
        }
    }

    #[test]
    fn script_vars_apply_update_env_names_and_clear_with_session_state() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "baseUrl=http://dev\n").unwrap();
        fs::write(dir.path().join("env/prod.env"), "baseUrl=http://prod\n").unwrap();
        fs::write(
            dir.path().join("users.http"),
            "GET {{baseUrl}}/users\nAuthorization: Bearer {{token}}\n",
        )
        .unwrap();

        let mut workspace = Workspace::default();
        workspace.open(dir.path()).unwrap();
        workspace
            .set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        let root = workspace.root().unwrap().to_path_buf();

        // Applying overlay updates env_names and resolves literally on subsequent sends.
        assert!(!workspace.env_names().unwrap().contains("token"));
        assert!(
            workspace
                .apply_script_overlay(
                    &root,
                    Some(Path::new("env/dev.env")),
                    &[OverlayOp::Set {
                        name: "token".into(),
                        value: "{{literal_not_expanded}}".into(),
                    }],
                )
                .unwrap()
        );
        assert!(workspace.env_names().unwrap().contains("token"));
        workspace.select(Path::new("users.http")).unwrap();
        let prepared = workspace.prepare_request().unwrap();
        assert_eq!(
            prepared.request.headers,
            [(
                "Authorization".into(),
                "Bearer {{literal_not_expanded}}".into()
            )]
        );

        // Stale snapshot (wrong env) is ignored.
        assert!(
            !workspace
                .apply_script_overlay(
                    &root,
                    Some(Path::new("env/prod.env")),
                    &[OverlayOp::Set {
                        name: "leaked".into(),
                        value: "nope".into(),
                    }],
                )
                .unwrap()
        );
        assert!(!workspace.script_vars().contains_key("leaked"));

        // Environment switch clears script_vars and removes them from env_names.
        workspace
            .set_environment(Some(PathBuf::from("env/prod.env")))
            .unwrap();
        assert!(workspace.script_vars().is_empty());
        assert!(!workspace.env_names().unwrap().contains("token"));

        // Deleting the selected environment file also clears script_vars.
        workspace
            .apply_script_overlay(
                &root,
                Some(Path::new("env/prod.env")),
                &[OverlayOp::Set {
                    name: "token".into(),
                    value: "abc".into(),
                }],
            )
            .unwrap();
        let ticket = workspace
            .prepare_file_action(Path::new("env/prod.env"))
            .unwrap();
        workspace.delete_file(&ticket).unwrap();
        assert!(workspace.script_vars().is_empty());
        assert!(!workspace.env_names().unwrap().contains("token"));
    }

    #[test]
    fn open_and_set_environment_record_env_errors_without_failing_after_commit() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        // Malformed .env.local (missing `=`) and malformed env/bad.env.
        fs::write(dir.path().join(".env.local"), "NOT_AN_ASSIGNMENT\n").unwrap();
        fs::write(dir.path().join("env/bad.env"), "BROKEN_LINE\n").unwrap();
        fs::write(dir.path().join("api.http"), "GET https://api.test\n").unwrap();

        let mut ws = Workspace::default();
        // `open` commits the workspace cleanly and surfaces the .env.local error via `env_names_error`.
        ws.open(dir.path()).unwrap();
        assert_eq!(
            ws.root(),
            Some(dir.path().canonicalize().unwrap().as_path())
        );
        assert!(ws.env_names().is_none());
        assert!(ws.env_names_error().is_some());

        // Fixing .env.local and switching to malformed `env/bad.env` still commits the env switch.
        fs::write(dir.path().join(".env.local"), "ok=1\n").unwrap();
        ws.refresh().unwrap();
        assert!(ws.env_names_error().is_none());

        ws.set_environment(Some(PathBuf::from("env/bad.env")))
            .unwrap();
        assert_eq!(ws.selected_environment(), Some(Path::new("env/bad.env")));
        assert!(ws.env_names().is_none());
        assert!(ws.env_names_error().is_some());
    }

    #[test]
    fn import_openapi_auto_selecting_env_clears_script_vars_and_advances_session_generation() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        let root = ws.root().unwrap().to_path_buf();
        let gen_before = ws.session_generation();
        ws.apply_script_overlay_in_session(
            gen_before,
            &root,
            &[OverlayOp::Set {
                name: "old_session_var".into(),
                value: "stale".into(),
            }],
        )
        .unwrap();
        assert!(!ws.script_vars().is_empty());

        let spec = r#"
openapi: 3.0.3
info:
  title: Demo
  version: 1.0.0
servers:
  - url: https://api.demo.test
paths:
  /ping:
    get:
      summary: Ping
      responses:
        '200':
          description: ok
"#;
        let parsed = crate::openapi::load_spec_str(spec, Some("demo"), false).unwrap();
        let plan = crate::openapi::plan_import(&parsed, &crate::openapi::default_options(&parsed))
            .unwrap();
        ws.import_openapi(&plan).unwrap();

        assert!(ws.selected_environment().is_some());
        assert!(ws.script_vars().is_empty());
        assert_ne!(ws.session_generation(), gen_before);
    }

    #[test]
    fn session_generation_blocks_aba_commits_and_survives_selected_env_rename() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "a=1\n").unwrap();
        fs::write(dir.path().join("env/prod.env"), "a=2\n").unwrap();
        fs::write(dir.path().join("api.http"), "GET https://api.test\n").unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        let root = ws.root().unwrap().to_path_buf();
        ws.set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        let gen_a = ws.session_generation();

        // ABA bounce: dev -> prod -> dev. Even though selected_environment is back to dev,
        // the old session_generation must be rejected.
        ws.set_environment(Some(PathBuf::from("env/prod.env")))
            .unwrap();
        ws.set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        let dummy = HttpResponse {
            status: 200,
            reason: "OK".into(),
            url: "https://api.test".into(),
            elapsed: std::time::Duration::from_millis(1),
            headers: vec![],
            body: br#"{"ok":true}"#.to_vec(),
            pretty_json: None,
            json_tree: None,
            format: crate::response_format::ResponseFormat::Json,
            prepared: None,
            oauth2_token: None,
        };
        assert!(!ws.record_named_response_in_session(
            gen_a,
            &root,
            PathBuf::from("api.http"),
            "ping".into(),
            &dummy,
        ));
        assert!(
            !ws.apply_script_overlay_in_session(
                gen_a,
                &root,
                &[OverlayOp::Set {
                    name: "x".into(),
                    value: "1".into(),
                }],
            )
            .unwrap()
        );

        // ABA via clear_session_state(): old generation is also rejected.
        let gen_b = ws.session_generation();
        ws.clear_session_state();
        assert!(!ws.record_named_response_in_session(
            gen_b,
            &root,
            PathBuf::from("api.http"),
            "ping".into(),
            &dummy,
        ));

        // Renaming the active env file within env/*.env keeps the same session_generation so
        // an in-flight request still commits cleanly.
        let gen_c = ws.session_generation();
        let ticket = ws.prepare_file_action(Path::new("env/dev.env")).unwrap();
        ws.rename_file(&ticket, Path::new("env/qa.env")).unwrap();
        assert_eq!(ws.selected_environment(), Some(Path::new("env/qa.env")));
        assert!(ws.record_named_response_in_session(
            gen_c,
            &root,
            PathBuf::from("api.http"),
            "ping".into(),
            &dummy,
        ));
    }
}
