mod session;

pub use crate::request::{PreparedRequest, SourceRequestContext, prepare_request_from_source};
pub use session::WorkspaceSession;

use crate::{
    editor::{EditorBuffer, SyntaxKind},
    env,
    explorer::{self, Entry},
    file_ops::{self, DirTicket, FileTicket},
    fs_safe::{self, PathMutation},
    http::HttpResponse,
    openapi::{ImportPlan, ImportSummary},
    parser,
    postman::{PlannedFileKind, PostmanImportPlan, PostmanImportSummary},
    response_ref::ResponseCache,
    script::{
        self, OverlayOp, ScriptVars,
        hooks::HookSlot,
        paired::{PairedScript, PairedScriptError},
    },
};
use anyhow::{Context, Result, bail};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// Borrowed parts of a [`Workspace`] needed to draw the editor.
pub struct EditorParts<'a> {
    pub buffer: Option<&'a mut EditorBuffer>,
    pub script: Option<Result<&'a PairedScript, &'a PairedScriptError>>,
    pub cached_responses: &'a ResponseCache,
}

/// Outcome of [`Workspace::set_request_id`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestIdRename {
    /// Previous `# @name` of the renamed block, if it had one.
    pub old: Option<String>,
    /// Whether this block uniquely owned `old`, so its script hooks, cached response, and
    /// response references moved with it. `false` when the block was unnamed, unchanged, or
    /// another block still shares `old`.
    pub moved: bool,
}

/// Whether the request at `index` can be named `new`. The error says why not, in words for the
/// user. `script` is the sidecar of the same file.
pub fn check_request_id(
    doc: &parser::Document,
    index: usize,
    script: Option<Result<&PairedScript, &PairedScriptError>>,
    new: &str,
) -> std::result::Result<(), &'static str> {
    if !crate::response_ref::is_valid_request_id(new) {
        return Err("Use letters, numbers, _ or -, starting with a letter or _");
    }
    let Some(block) = doc.blocks.get(index) else {
        return Err("The request no longer exists");
    };
    if block.request_id.is_none() && block.layout.is_none() {
        return Err("Fix this request before naming it");
    }
    let others = || {
        let blocks = doc.blocks.iter().enumerate();
        blocks.filter_map(|(i, block)| block.request_id.as_deref().filter(|_| i != index))
    };
    if others().any(|id| id == new) {
        return Err("Another request in this file has this name");
    }
    let old = block.request_id.as_deref();
    match (old, script) {
        (Some(old), _) if old == new => Ok(()),
        (Some(_), Some(Err(_))) => Err("The script file could not be opened"),
        // The script keeps the name when another request still uses it.
        (Some(old), Some(Ok(script))) if !others().any(|id| id == old) => {
            script.hooks().check_rename(old, new)
        }
        _ => Ok(()),
    }
}

#[derive(Default)]
pub struct Workspace {
    root: Option<PathBuf>,
    tree: Vec<Entry>,
    tree_revision: u64,
    buffer: Option<EditorBuffer>,
    /// The sidecar of the `.http` file in `buffer`, when it has one. Never open here and in
    /// `buffer` at the same time.
    script: Option<Result<PairedScript, PairedScriptError>>,
    cursor_index: usize,
    environments: Vec<PathBuf>,
    /// Env-file and script-overlay names. Refreshed on open, environment
    /// change, overlay updates, and Refresh. File-level names are added by the editor.
    env_names: BTreeSet<String>,
    env_names_ok: bool,
    env_names_error: Option<String>,
    env_names_revision: u64,
    session: WorkspaceSession,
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

    /// The sidecar of the open `.http` file, or why it could not be opened. `None` when the
    /// file has no sidecar.
    pub fn paired_script(&self) -> Option<Result<&PairedScript, &PairedScriptError>> {
        self.script.as_ref().map(Result::as_ref)
    }

    /// Whether the open file or its sidecar has unsaved edits.
    pub fn has_unsaved_changes(&self) -> bool {
        self.buffer.as_ref().is_some_and(EditorBuffer::is_dirty) || self.script_is_dirty()
    }

    /// Edit a hook in the open file's sidecar, without saving it. Returns whether it changed.
    pub fn set_hook_body(&mut self, id: &str, slot: HookSlot, body: &str) -> Result<bool> {
        match &mut self.script {
            Some(Ok(script)) => script.set_hook_body(id, slot, body),
            _ => bail!("The script file is no longer open"),
        }
    }

    /// Add a hook to the open file's sidecar, without saving it. Creates the sidecar as an empty
    /// file first if there is none. Returns a warning if the file list could not be refreshed.
    pub fn create_hook(
        &mut self,
        id: &str,
        slot: HookSlot,
        content: &str,
    ) -> Result<Option<String>> {
        let mut warning = None;
        if self.script.is_none() {
            let root = self.root.clone().context("Open a workspace first")?;
            let http = (self.buffer.as_ref())
                .filter(|buffer| buffer.syntax_kind() == SyntaxKind::Http)
                .context("Open a .http file first")?;
            let sidecar = script::discover::sidecar_path(http.path());
            file_ops::write_new_batch(&root, &[(&sidecar, "")])?;
            warning = self.refresh_warning("Script file created");
            self.sync_script();
        }
        match &mut self.script {
            Some(Ok(script)) => script.create_hook(id, slot, content).map(|()| warning),
            Some(Err(error)) => bail!("{}", error.message),
            None => bail!("The script file could not be opened"),
        }
    }

    /// Set the `# @name` of a request in the open file, without saving it. A renamed request keeps
    /// its hooks, its cached response, and the `{{<name>.response...}}` references in this file.
    pub fn set_request_id(&mut self, index: usize, new: &str) -> Result<RequestIdRename> {
        let buffer = (self.buffer.as_mut())
            .filter(|buffer| buffer.syntax_kind() == SyntaxKind::Http)
            .context("Open a .http file first")?;
        let doc = parser::parse_document(buffer.text());
        let block = doc
            .blocks
            .get(index)
            .context("The request no longer exists")?;
        let script = self.script.as_ref().map(Result::as_ref);
        check_request_id(&doc, index, script, new).map_err(anyhow::Error::msg)?;
        let old = block.request_id.clone();
        if old.as_deref() == Some(new) {
            return Ok(RequestIdRename { old, moved: false });
        }
        // Two requests can share a name by mistake. The other one then keeps everything.
        let moved = old.as_deref().filter(|&old| {
            let has_id = |other: &&parser::RequestBlock| other.request_id.as_deref() == Some(old);
            doc.blocks.iter().filter(has_id).count() == 1
        });
        // Validate and stage the `.http` mutation before touching the sidecar so an
        // error can never leave the `.http` buffer and `.http.js` sidecar out of sync.
        let mut next_text = buffer.text().to_owned();
        if !parser::set_request_id(&mut next_text, block, new) {
            bail!("Could not update request name");
        }
        if let Some(old) = moved {
            crate::response_ref::rename_references(&mut next_text, old, new);
        }
        if let (Some(old), Some(Ok(script))) = (moved, &mut self.script) {
            script.rename_request(old, new)?;
        }
        buffer.edit_text_if_changed(|_, text| {
            let changed = *text != next_text;
            if changed {
                *text = next_text;
            }
            (changed, changed)
        });
        if let Some(old) = moved {
            self.session.rename_cached_response(buffer.path(), old, new);
        }
        let did_move = moved.is_some();
        Ok(RequestIdRename {
            old,
            moved: did_move,
        })
    }

    /// Drop unsaved edits to the sidecar and read it from disk again.
    pub fn discard_script_edits(&mut self) {
        self.script = None;
        self.sync_script();
    }

    /// Text of the open file and its sidecar, leaving out what is already saved.
    pub fn unsaved_text(&self) -> String {
        let script = match &self.script {
            Some(Ok(script)) => Some(script.buffer()),
            _ => None,
        };
        let unsaved: Vec<&str> = (self.buffer.iter().chain(script))
            .filter(|buffer| buffer.is_dirty())
            .map(EditorBuffer::text)
            .collect();
        unsaved.join("\n\n")
    }

    fn script_is_dirty(&self) -> bool {
        matches!(&self.script, Some(Ok(script)) if script.buffer().is_dirty())
    }

    fn script_path(&self) -> Option<&Path> {
        self.script.as_ref().map(|script| match script {
            Ok(script) => script.buffer().path(),
            Err(error) => error.path.as_path(),
        })
    }

    /// Split-borrow the active mutable buffer alongside its sidecar and the read-only in-memory
    /// response cache.
    pub fn editor_parts_mut(&mut self) -> EditorParts<'_> {
        EditorParts {
            buffer: self.buffer.as_mut(),
            script: self.script.as_ref().map(Result::as_ref),
            cached_responses: self.session.cached_responses(),
        }
    }

    /// Replace the open file, and open its sidecar with it. Save both buffers first.
    fn set_buffer(&mut self, buffer: Option<EditorBuffer>) {
        self.buffer = buffer;
        self.cursor_index = 0;
        self.sync_script();
    }

    /// Bring the paired sidecar in line with the open file and with the disk. Unsaved edits to
    /// the sidecar are always kept; saving reports the conflict instead.
    fn sync_script(&mut self) {
        let wanted = match (&self.root, &self.buffer) {
            (Some(root), Some(buffer)) if buffer.syntax_kind() == SyntaxKind::Http => {
                Some((root, script::discover::sidecar_path(buffer.path())))
            }
            _ => None,
        };
        let Some((root, path)) = wanted else {
            self.script = None;
            return;
        };
        let same_file = self.script_path() == Some(path.as_path());
        if same_file && self.script_is_dirty() {
            return;
        }
        match (PairedScript::load_optional(root, &path), &self.script) {
            // Keep the open buffer, so its hook positions stay valid.
            (Some(Ok(loaded)), Some(Ok(open)))
                if same_file && open.buffer().same_file_contents(loaded.buffer()) => {}
            (loaded, _) => self.script = loaded,
        }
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
        self.session.selected_environment()
    }

    pub fn session_generation(&self) -> u64 {
        self.session.generation()
    }

    pub fn env_names(&self) -> Option<&BTreeSet<String>> {
        self.env_names_ok.then_some(&self.env_names)
    }

    pub fn env_names_revision(&self) -> u64 {
        self.env_names_revision
    }

    pub fn env_names_error(&self) -> Option<&str> {
        self.env_names_error.as_deref()
    }

    pub fn cached_responses(&self) -> &ResponseCache {
        self.session.cached_responses()
    }

    pub fn script_vars(&self) -> &ScriptVars {
        self.session.script_vars()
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
            || self.session.generation() != session_generation
        {
            return false;
        }
        self.session
            .record_named_response(file_path, request_id, response);
        true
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
            || self.session.generation() != session_generation
        {
            return Ok(false);
        }
        if ops.is_empty() {
            return Ok(true);
        }
        self.session.apply_script_overlay(ops)?;
        self.reload_env_names();
        Ok(true)
    }

    pub fn remove_script_var(&mut self, name: &str) -> bool {
        let removed = self.session.remove_script_var(name);
        if removed {
            self.reload_env_names();
        }
        removed
    }

    pub fn clear_script_vars(&mut self) {
        if self.session.clear_script_vars() {
            self.reload_env_names();
        }
    }

    pub fn remove_cached_response(&mut self, file_path: &Path, request_id: &str) -> bool {
        self.session.remove_cached_response(file_path, request_id)
    }

    /// Clear all in-memory session state (`cached_responses` and `script_vars`) and
    /// refresh known editor variable names.
    pub fn clear_session_state(&mut self) {
        self.session.clear();
        self.reload_env_names();
    }

    pub fn open(&mut self, path: &Path) -> Result<()> {
        let root = fs_safe::canonical_safe_root(path)?;
        let tree = explorer::scan(&root)?;
        let environments = env::discover(&root)?;
        self.save()?;
        self.root = Some(root);
        self.tree = tree;
        self.tree_revision = self.tree_revision.wrapping_add(1);
        self.set_buffer(None);
        self.environments = environments;
        self.session.reset(None);
        self.reload_env_names();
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
        if self.script_path() == Some(path) {
            // The file to open is the sidecar that may have unsaved edits here.
            self.save()?;
        }
        let root = self.root.as_ref().context("Open a workspace first")?;
        let next = EditorBuffer::load(root, path)?;
        self.save()?;
        self.set_buffer(Some(next));
        Ok(())
    }

    /// Save the open file and its sidecar. Both are checked before either is written. The two
    /// writes are not atomic together: if the second fails, its edits stay in memory and the
    /// error names the file.
    pub fn save(&mut self) -> Result<bool> {
        let Some(root) = &self.root else {
            return Ok(false);
        };
        let pending = match &self.buffer {
            Some(buffer) => buffer.prepare_save(root)?,
            None => None,
        };
        let pending_script = match &mut self.script {
            Some(Ok(script)) => {
                let result = script.prepare_save(root);
                script.record_save(&result);
                result?
            }
            _ => None,
        };
        let saved = pending.is_some();
        let saved_script = pending_script.is_some();
        if let (Some(buffer), Some(pending)) = (&mut self.buffer, pending) {
            buffer.commit_save(pending)?;
        }
        let script_result = match (&mut self.script, pending_script) {
            (Some(Ok(script)), Some(pending)) => {
                let result = script.commit_save(pending);
                script.record_save(&result);
                result
            }
            _ => Ok(()),
        };
        if saved
            && self
                .buffer
                .as_ref()
                .is_some_and(|buffer| self.session.selected_environment() == Some(buffer.path()))
        {
            // Keep syntax-highlight env names in sync when saving active env files.
            self.reload_env_names();
        }
        script_result?;
        Ok(saved || saved_script)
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
            self.reload_env_names();
            self.sync_script();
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
        self.reload_env_names();
        Ok(())
    }

    /// Environment-file and script-overlay names. A failed load keeps the previous snapshot
    /// marked unusable so the editor does not paint every placeholder red.
    fn reload_env_names(&mut self) {
        self.env_names_revision = self.env_names_revision.wrapping_add(1);
        let Some(root) = &self.root else {
            self.env_names.clear();
            self.env_names_ok = true;
            self.env_names_error = None;
            return;
        };
        match env::known_names_with_overlay(
            root,
            self.session.selected_environment(),
            "",
            self.session.script_vars().keys(),
        ) {
            Ok(names) => {
                self.env_names = names;
                self.env_names_ok = true;
                self.env_names_error = None;
            }
            Err(error) => {
                self.env_names_ok = false;
                self.env_names_error = Some(format!("{error:#}"));
            }
        }
    }

    pub fn environment_label(&self) -> String {
        self.session.environment_label()
    }

    pub fn prepare_request_with_scripts(&mut self, load_scripts: bool) -> Result<PreparedRequest> {
        let cursor = self.cursor_index;
        self.prepare_request_with(load_scripts, |text, blocks| {
            let line = parser::cursor_line(text, cursor);
            parser::block_at_cursor(blocks, line).context("No request under the cursor")
        })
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
        if buffer.syntax_kind() != SyntaxKind::Http {
            bail!("Requests can only be sent from .http files");
        }
        self.save()?;
        // Sending reads the sidecar from disk, so show the same version.
        self.sync_script();
        let buffer = self.buffer.as_ref().context("Select a .http file first")?;
        let root = self.root.as_ref().context("Open a workspace first")?;
        prepare_request_from_source(
            SourceRequestContext {
                root,
                selected_environment: self.session.selected_environment(),
                file_path: buffer.path(),
                source: buffer.text(),
                cached_responses: self.session.cached_responses(),
                script_vars: self.session.script_vars(),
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
        let source = fs_safe::read_workspace_utf8_optional(
            &root,
            http_path,
            fs_safe::MAX_TEXT_FILE_BYTES,
            &http_path.display().to_string(),
            "8 MiB editable text file limit",
        )?
        .with_context(|| format!("Paired file {} does not exist", http_path.display()))?;
        let mut chosen_index = 0usize;
        let prepared = prepare_request_from_source(
            SourceRequestContext {
                root: &root,
                selected_environment: self.session.selected_environment(),
                file_path: http_path,
                source: &source,
                cached_responses: self.session.cached_responses(),
                script_vars: self.session.script_vars(),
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
        if SyntaxKind::for_path(http_path) != SyntaxKind::Http {
            bail!("Script sidecars can only be created for .http files");
        }
        let sidecar = script::discover::sidecar_path(http_path);
        let request_ids: Vec<String> =
            if let Some(buf) = self.buffer.as_ref().filter(|buf| buf.path() == http_path) {
                parser::parse(buf.text())
                    .into_iter()
                    .filter_map(|block| block.request_id)
                    .collect()
            } else if let Some(root) = &self.root
                && let Ok(Some(source)) = fs_safe::read_workspace_utf8_optional(
                    root,
                    http_path,
                    fs_safe::MAX_TEXT_FILE_BYTES,
                    &http_path.display().to_string(),
                    "8 MiB editable text file limit",
                )
            {
                parser::parse(&source)
                    .into_iter()
                    .filter_map(|block| block.request_id)
                    .collect()
            } else {
                Vec::new()
            };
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
        if let Some(Ok(script)) = &self.script
            && script.buffer().path() == path
        {
            script.buffer().ensure_unchanged(&root)?;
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
                self.set_buffer(Some(buffer));
                None
            }
            Err(error) => Some(format!("File created, but could not open it: {error:#}")),
        };
        Ok(load_warning.or(self.refresh_warning("File created")))
    }

    fn refresh_file_ticket_after_save(
        &mut self,
        root: &Path,
        ticket: &FileTicket,
    ) -> Result<(bool, FileTicket)> {
        let script_matches = self.script_path() == Some(ticket.path.as_path());
        let script_edited = script_matches && self.script_is_dirty();
        self.save()?;
        let active_buffer = self
            .buffer
            .as_ref()
            .filter(|buffer| buffer.path() == ticket.path);
        let active = active_buffer.is_some();
        let current_ticket = if let Some(buffer) = active_buffer {
            buffer.ensure_unchanged(root)?;
            file_ops::ticket(root, &ticket.path)?
        } else if script_matches {
            if let Some(Ok(script)) = &self.script {
                script.buffer().ensure_unchanged(root)?;
            }
            if script_edited {
                // Saving just wrote this file, so the old ticket no longer matches it.
                file_ops::ticket(root, &ticket.path)?
            } else {
                ticket.clone()
            }
        } else {
            ticket.clone()
        };
        Ok((active, current_ticket))
    }

    fn refresh_dir_ticket_after_save(
        &mut self,
        root: &Path,
        ticket: &DirTicket,
    ) -> Result<(bool, DirTicket)> {
        let saved = self.save()?;
        let buffer_in_dir = match self
            .buffer
            .as_ref()
            .filter(|buffer| buffer.path().starts_with(&ticket.path))
        {
            Some(buffer) => {
                buffer.ensure_unchanged(root)?;
                true
            }
            None => false,
        };
        let script_in_dir = match &self.script {
            Some(Ok(script)) if script.buffer().path().starts_with(&ticket.path) => {
                script.buffer().ensure_unchanged(root)?;
                true
            }
            _ => false,
        };
        let current = if saved && (buffer_in_dir || script_in_dir) {
            file_ops::dir_ticket(root, &ticket.path)?
        } else {
            ticket.clone()
        };
        Ok((buffer_in_dir, current))
    }

    fn finish_path_mutation(
        &mut self,
        mutation: PathMutation<'_>,
        success: &str,
    ) -> Option<String> {
        // The open file or its sidecar may have moved, appeared, or gone.
        self.sync_script();
        let env_reset = self.session.apply_path_mutation(mutation);
        let warning = self.refresh_warning(success);
        if warning.is_some() && env_reset {
            self.reload_env_names();
        }
        warning
    }

    pub fn rename_file(
        &mut self,
        ticket: &FileTicket,
        destination: &Path,
    ) -> Result<Option<String>> {
        let root = self.root.clone().context("Open a workspace first")?;
        file_ops::check_rename_destination(&root, &ticket.path, destination)?;
        file_ops::check_ticket(&root, ticket)?;
        let (active, current_ticket) = self.refresh_file_ticket_after_save(&root, ticket)?;
        file_ops::rename(&root, &current_ticket, destination)?;
        if active && let Some(buffer) = &mut self.buffer {
            buffer.set_path(destination.to_path_buf());
        }
        Ok(self.finish_path_mutation(
            PathMutation::FileRenamed {
                old: &ticket.path,
                new: destination,
            },
            "File renamed",
        ))
    }

    pub fn delete_file(&mut self, ticket: &FileTicket) -> Result<Option<String>> {
        let root = self.root.clone().context("Open a workspace first")?;
        file_ops::check_ticket(&root, ticket)?;
        let (active, current_ticket) = self.refresh_file_ticket_after_save(&root, ticket)?;
        file_ops::delete(&root, &current_ticket)?;
        if active {
            self.set_buffer(None);
        }
        Ok(self.finish_path_mutation(PathMutation::FileDeleted(&ticket.path), "File deleted"))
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
        if let Some(Ok(script)) = &self.script
            && script.buffer().path().starts_with(path)
        {
            script.buffer().ensure_unchanged(&root)?;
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
        file_ops::check_rename_destination(&root, &ticket.path, destination)?;
        file_ops::check_dir_ticket(&root, ticket)?;
        let (_, current) = self.refresh_dir_ticket_after_save(&root, ticket)?;
        file_ops::rename_dir(&root, &current, destination)?;
        if let Some(buffer) = &mut self.buffer
            && let Ok(rest) = buffer.path().strip_prefix(&ticket.path)
        {
            let next_path = destination.join(rest);
            buffer.set_path(next_path);
        }
        Ok(self.finish_path_mutation(
            PathMutation::DirRenamed {
                old: &ticket.path,
                new: destination,
            },
            "Folder renamed",
        ))
    }

    pub fn delete_dir(&mut self, ticket: &DirTicket) -> Result<Option<String>> {
        let root = self.root.clone().context("Open a workspace first")?;
        file_ops::check_dir_ticket(&root, ticket)?;
        let (buffer_in_dir, current) = self.refresh_dir_ticket_after_save(&root, ticket)?;
        file_ops::delete_dir(&root, &current)?;
        if buffer_in_dir {
            self.set_buffer(None);
        }
        Ok(self.finish_path_mutation(PathMutation::DirDeleted(&ticket.path), "Folder deleted"))
    }

    /// Export a request from the active `.http` buffer as a POSIX shell `curl` command
    /// without autosaving to disk.
    pub fn export_request_as_curl(
        &self,
        block_index: Option<usize>,
        resolve_variables: bool,
    ) -> Result<crate::curl::CurlExportResult> {
        let buffer = self.buffer.as_ref().context("Select a .http file first")?;
        if buffer.syntax_kind() != SyntaxKind::Http {
            bail!("Requests can only be exported from .http files");
        }
        let source = buffer.text();
        let blocks = parser::parse(source);
        let block = match block_index {
            Some(index) => blocks
                .get(index)
                .with_context(|| format!("Request #{} does not exist", index + 1))?,
            None => {
                let line = parser::cursor_line(source, self.cursor_index);
                parser::block_at_cursor(&blocks, line)
                    .or_else(|| (blocks.len() == 1).then(|| &blocks[0]))
                    .context("No request under the cursor")?
            }
        };
        let request = block
            .request
            .as_ref()
            .map_err(|error| anyhow::anyhow!("{error}"))?
            .clone();
        if !resolve_variables {
            return Ok(crate::curl::export_request_as_curl(&request, None, false));
        }
        let root = self.root.as_ref().context("Open a workspace first")?;
        let variables = env::Variables::load_with_overlay(
            root,
            self.session.selected_environment(),
            source,
            self.session.script_vars().as_values_ref(),
        )?;
        let resolved = variables.resolve_request_with_tracking(
            request,
            root,
            buffer.path(),
            self.session.cached_responses(),
        )?;
        Ok(crate::curl::export_request_as_curl(
            &resolved.request,
            Some(&resolved.prepared_body),
            resolved.used_secrets,
        ))
    }

    /// Validate a destination path for creating a new `.http` file inside the workspace
    /// (allowing missing safe parent directories and rejecting collisions, symlinks,
    /// traversal, `.git`/`.reqdeck`, and non-`.http` extensions).
    pub fn validate_new_http_file_path(&self, path: &Path) -> Result<()> {
        let root = self.root.as_ref().context("Open a workspace first")?;
        if path.as_os_str().is_empty() {
            bail!("Enter a file path ending with .http");
        }
        if SyntaxKind::for_path(path) != SyntaxKind::Http {
            bail!("File path must end with .http");
        }
        file_ops::check_new_file_with_parents(root, path)
    }

    /// Validate, save the current buffer, atomically create a new `.http` file (creating
    /// missing safe parent folders if needed), open it, and refresh the explorer.
    pub fn create_http_file_with_contents(
        &mut self,
        path: &Path,
        contents: &str,
    ) -> Result<Option<String>> {
        self.validate_new_http_file_path(path)?;
        let root = self.root.clone().context("Open a workspace first")?;
        self.save()?;
        file_ops::write_new_batch(&root, &[(path, contents)])?;
        let load_warning = match EditorBuffer::load(&root, path) {
            Ok(buffer) => {
                self.set_buffer(Some(buffer));
                None
            }
            Err(error) => Some(format!("File created, but could not open it: {error:#}")),
        };
        Ok(load_warning.or(self.refresh_warning("File created")))
    }

    /// Pre-flight check all planned import destinations against the current workspace.
    pub fn validate_import_plan(&self, plan: &ImportPlan) -> Vec<(PathBuf, String)> {
        let paths: Vec<&Path> = plan.files.iter().map(|f| f.path.as_path()).collect();
        self.validate_planned_paths(&paths)
    }

    /// Pre-flight check all planned Postman import destinations against the current workspace.
    pub fn validate_postman_import_plan(&self, plan: &PostmanImportPlan) -> Vec<(PathBuf, String)> {
        let paths: Vec<&Path> = plan.files.iter().map(|f| f.path.as_path()).collect();
        self.validate_planned_paths(&paths)
    }

    fn validate_planned_paths(&self, paths: &[&Path]) -> Vec<(PathBuf, String)> {
        let Some(root) = &self.root else {
            return vec![(PathBuf::new(), "Open a workspace first".into())];
        };
        if paths.is_empty() {
            return vec![(PathBuf::new(), "No files to import".into())];
        }
        file_ops::validate_new_batch(root, paths)
    }

    /// Autosave the current buffer, validate and write all files in `plan`, refresh
    /// the workspace tree/environments, open the first `.http` file, and auto-select
    /// the generated `env/*.env` file only if no environment is currently selected.
    pub fn import_openapi(&mut self, plan: &ImportPlan) -> Result<ImportSummary> {
        let batch: Vec<(&Path, &str)> = plan
            .files
            .iter()
            .map(|f| (f.path.as_path(), f.contents.as_str()))
            .collect();
        let first_http_file = plan
            .files
            .iter()
            .find(|f| !f.is_env)
            .map(|f| f.path.clone());
        let env_file = plan.files.iter().find(|f| f.is_env).map(|f| f.path.clone());
        let http_file_count = plan.files.iter().filter(|f| !f.is_env).count();

        let warning =
            self.execute_import_batch(&batch, first_http_file.as_deref(), env_file.as_deref())?;

        Ok(ImportSummary {
            endpoint_count: plan.endpoint_count,
            http_file_count,
            env_file,
            first_http_file,
            warning,
        })
    }

    /// Autosave the current buffer, validate and write all files in a Postman import `plan`,
    /// refresh the workspace tree/environments, open the first `.http` file, and auto-select
    /// the generated `env/*.env` file only if no environment is currently selected.
    pub fn import_postman(&mut self, plan: &PostmanImportPlan) -> Result<PostmanImportSummary> {
        let batch: Vec<(&Path, &str)> = plan
            .files
            .iter()
            .map(|f| (f.path.as_path(), f.contents.as_str()))
            .collect();
        let first_http_file = plan
            .files
            .iter()
            .find(|f| f.kind == PlannedFileKind::Http)
            .map(|f| f.path.clone());
        let env_file = plan
            .files
            .iter()
            .find(|f| f.kind == PlannedFileKind::Env)
            .map(|f| f.path.clone());
        let http_file_count = plan
            .files
            .iter()
            .filter(|f| f.kind == PlannedFileKind::Http)
            .count();
        let script_file_count = plan
            .files
            .iter()
            .filter(|f| f.kind == PlannedFileKind::Script)
            .count();

        let warning =
            self.execute_import_batch(&batch, first_http_file.as_deref(), env_file.as_deref())?;

        Ok(PostmanImportSummary {
            request_count: plan.request_count,
            http_file_count,
            script_file_count,
            env_file,
            first_http_file,
            warning,
        })
    }

    fn execute_import_batch(
        &mut self,
        batch: &[(&Path, &str)],
        first_http_file: Option<&Path>,
        env_file: Option<&Path>,
    ) -> Result<Option<String>> {
        let paths: Vec<&Path> = batch.iter().map(|(p, _)| *p).collect();
        let errors = self.validate_planned_paths(&paths);
        if let Some((_, first)) = errors.first() {
            bail!("{first}");
        }
        let root = self.root.clone().context("Open a workspace first")?;
        self.save()?;

        file_ops::write_new_batch(&root, batch)?;

        let refresh_warning = self.refresh_warning("Import completed");

        let load_warning = if let Some(first_path) = first_http_file {
            match EditorBuffer::load(&root, first_path) {
                Ok(buffer) => {
                    self.set_buffer(Some(buffer));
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

        if self.session.selected_environment().is_none()
            && let Some(env_path) = env_file
            && self.environments.iter().any(|p| p == env_path)
        {
            self.session.reset(Some(env_path.to_path_buf()));
            self.reload_env_names();
        }

        Ok(load_warning.or(refresh_warning))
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

    const SCRIPT: &str = "request(\"a\", {\n  after(res) {\n    x();\n  },\n});\n";

    /// Workspace with `p.http` open next to its sidecar, plus `other.http` without one.
    fn paired_workspace() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("p.http"),
            "### A\n# @name a\nGET http://a.test\n",
        )
        .unwrap();
        fs::write(dir.path().join("p.http.js"), SCRIPT).unwrap();
        fs::write(dir.path().join("other.http"), "GET http://b.test\n").unwrap();
        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("p.http")).unwrap();
        (dir, ws)
    }

    #[track_caller]
    fn script(ws: &Workspace) -> &PairedScript {
        match ws.paired_script() {
            Some(Ok(script)) => script,
            Some(Err(error)) => panic!("sidecar failed to open: {}", error.message),
            None => panic!("no sidecar is open"),
        }
    }

    fn edit_script(ws: &mut Workspace, body: &str) {
        ws.set_hook_body("a", HookSlot::After, body).unwrap();
    }

    fn edited_script(body: &str) -> String {
        SCRIPT.replace("\n    x();\n  ", body)
    }

    #[test]
    fn sidecar_opens_with_its_http_file_and_never_twice() {
        let (dir, mut ws) = paired_workspace();
        assert_eq!(script(&ws).buffer().text(), SCRIPT);

        ws.select(Path::new("other.http")).unwrap();
        assert!(ws.paired_script().is_none());

        // Opening the sidecar itself carries over edits made next to the .http file.
        ws.select(Path::new("p.http")).unwrap();
        edit_script(&mut ws, " y(); ");
        ws.select(Path::new("p.http.js")).unwrap();
        assert!(ws.paired_script().is_none());
        assert_eq!(ws.buffer().unwrap().text(), edited_script(" y(); "));

        ws.buffer_mut()
            .unwrap()
            .edit_text(|text| text.insert_str(0, "// top\n"));
        ws.select(Path::new("p.http")).unwrap();
        assert!(script(&ws).buffer().text().starts_with("// top\n"));

        // A sidecar that can't be opened never stops the .http file from opening.
        fs::write(dir.path().join("other.http.js"), [0xff, 0xfe]).unwrap();
        ws.select(Path::new("other.http")).unwrap();
        assert_eq!(ws.buffer().unwrap().path(), Path::new("other.http"));
        assert!(matches!(ws.paired_script(), Some(Err(error))
            if error.path == Path::new("other.http.js") && error.message.contains("UTF-8")));
    }

    #[test]
    fn save_writes_both_files_and_checks_both_first() {
        let (dir, mut ws) = paired_workspace();
        let read = |name: &str| fs::read_to_string(dir.path().join(name)).unwrap();
        assert!(!ws.save().unwrap());

        edit_script(&mut ws, " y(); ");
        assert!(ws.has_unsaved_changes());
        assert!(ws.save().unwrap());
        assert!(!ws.has_unsaved_changes());
        assert_eq!(read("p.http.js"), edited_script(" y(); "));

        // An outside change to the sidecar blocks both writes and keeps both edits.
        let http_before = read("p.http");
        fs::write(dir.path().join("p.http.js"), "// theirs\n").unwrap();
        edit_script(&mut ws, " mine(); ");
        ws.buffer_mut()
            .unwrap()
            .edit_text(|text| text.push_str("X-Mine: 1\n"));
        for _ in 0..2 {
            let error = ws.save().unwrap_err().to_string();
            assert!(error.contains("p.http.js changed outside"), "{error}");
        }
        assert!(ws.prepare_request_by_index_with_scripts(0, true).is_err());
        assert!(ws.select(Path::new("other.http")).is_err());
        ws.refresh().unwrap();
        let unsaved = ws.unsaved_text();
        assert!(unsaved.contains("X-Mine") && unsaved.contains("mine();"));
        assert_eq!(read("p.http"), http_before);
        assert_eq!(read("p.http.js"), "// theirs\n");
        assert_eq!(script(&ws).buffer().text(), edited_script(" mine(); "));
        assert!(ws.buffer().unwrap().text().contains("X-Mine"));
        let error = script(&ws).save_error().unwrap();
        assert!(error.contains("p.http.js changed outside"), "{error}");

        // Discarding drops only the script edit, and saving works again.
        ws.discard_script_edits();
        assert_eq!(script(&ws).buffer().text(), "// theirs\n");
        assert_eq!(script(&ws).save_error(), None);
        assert!(ws.save().unwrap());
        assert!(read("p.http").contains("X-Mine"));
        assert!(ws.set_hook_body("a", HookSlot::After, "x").is_err());
    }

    #[test]
    fn creating_a_hook_creates_the_sidecar_when_needed() {
        let (dir, mut ws) = paired_workspace();
        ws.create_hook("a", HookSlot::Before, "y();").unwrap();
        assert_eq!(
            script(&ws).buffer().text(),
            "request(\"a\", {\n  after(res) {\n    x();\n  },\n  before(req, ctx) {\n    y();\n  },\n});\n"
        );
        assert!(ws.create_hook("a", HookSlot::Before, "z();").is_err());

        ws.select(Path::new("other.http")).unwrap();
        ws.buffer_mut()
            .unwrap()
            .edit_text(|text| text.insert_str(0, "# @name b\n"));
        let tree_revision = ws.tree_revision();
        assert_eq!(
            ws.create_hook("b", HookSlot::After, "x();\ny();").unwrap(),
            None
        );
        assert!(ws.has_unsaved_changes());
        assert_ne!(ws.tree_revision(), tree_revision);
        ws.save().unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("other.http.js")).unwrap(),
            "request(\"b\", {\n  after(res, req, ctx) {\n    x();\n    y();\n  },\n});\n"
        );
        assert_eq!(
            ws.prepare_request_by_index_with_scripts(0, true)
                .unwrap()
                .script
                .is_some(),
            cfg!(feature = "scripting")
        );

        // A script that appeared in the meantime is never overwritten.
        fs::write(dir.path().join("third.http"), "GET http://c.test\n").unwrap();
        ws.select(Path::new("third.http")).unwrap();
        fs::write(dir.path().join("third.http.js"), "// theirs\n").unwrap();
        assert!(ws.create_hook("c", HookSlot::After, "x();").is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join("third.http.js")).unwrap(),
            "// theirs\n"
        );
    }

    #[test]
    fn renaming_a_request_keeps_its_hooks_response_and_references() {
        let (dir, mut ws) = paired_workspace();
        let http = "### A\n# @name a\nGET http://a.test\n\n### B\n# @name b\nGET http://b.test/{{a.response.body.$.id}}\n\n### C\nGET http://c.test\n";
        ws.buffer_mut()
            .unwrap()
            .edit_text(|text| *text = http.into());
        let response = HttpResponse {
            status: 200,
            reason: "OK".into(),
            url: "http://a.test".into(),
            elapsed: std::time::Duration::ZERO,
            headers: Vec::new(),
            body: b"{}".to_vec(),
            pretty_json: None,
            json_tree: None,
            format: crate::response_format::ResponseFormat::Plain,
            prepared: None,
        };
        let file = Path::new("p.http");
        let root = ws.root().unwrap().to_path_buf();
        let generation = ws.session_generation();
        assert!(ws.record_named_response_in_session(
            generation,
            &root,
            file.to_path_buf(),
            "a".into(),
            &response,
        ));

        for (index, name, message) in [
            (0, "b", "Another request"),
            (2, "a", "Another request"),
            (0, "a b", "Use letters"),
        ] {
            let error = ws.set_request_id(index, name).unwrap_err().to_string();
            assert!(error.contains(message), "{error}");
        }
        assert_eq!(ws.buffer().unwrap().text(), http);

        assert_eq!(
            ws.set_request_id(0, "login").unwrap(),
            RequestIdRename {
                old: Some("a".into()),
                moved: true,
            }
        );
        let renamed = http
            .replace("@name a", "@name login")
            .replace("{{a.", "{{login.");
        assert_eq!(ws.buffer().unwrap().text(), renamed);
        assert_eq!(
            script(&ws).buffer().text(),
            SCRIPT.replace("\"a\"", "\"login\"")
        );
        assert!(ws.cached_responses().contains(file, "login"));
        assert!(!ws.cached_responses().contains(file, "a"));
        assert_eq!(
            ws.set_request_id(2, "third").unwrap(),
            RequestIdRename {
                old: None,
                moved: false,
            }
        );
        ws.save().unwrap();

        // Renaming one of two requests that share a name leaves the other one's script alone.
        ws.buffer_mut()
            .unwrap()
            .edit_text(|text| *text = text.replace("@name b", "@name login"));
        assert_eq!(
            ws.set_request_id(1, "second").unwrap(),
            RequestIdRename {
                old: Some("login".into()),
                moved: false,
            }
        );
        assert!(script(&ws).hooks().has_request("login"));
        assert!(ws.buffer().unwrap().text().contains("{{login.response"));

        // An unreadable script would silently stop matching.
        ws.save().unwrap();
        fs::write(dir.path().join("p.http.js"), [0xff]).unwrap();
        ws.refresh().unwrap();
        assert!(ws.set_request_id(0, "x").is_err());
    }

    #[test]
    fn oversized_sidecar_edits_are_not_saved() {
        let (dir, mut ws) = paired_workspace();
        edit_script(&mut ws, &" ".repeat(1024 * 1024));
        assert!(ws.save().unwrap_err().to_string().contains("1 MiB"));
        assert_eq!(
            fs::read_to_string(dir.path().join("p.http.js")).unwrap(),
            SCRIPT
        );
        // Reverting back to clean clears the remembered save error so later small edits don't
        // resurrect it.
        edit_script(&mut ws, "\n    x();\n  ");
        assert!(!ws.has_unsaved_changes());
        assert_eq!(script(&ws).save_error(), None);
        edit_script(&mut ws, "\n    y();\n  ");
        assert_eq!(script(&ws).save_error(), None);
        edit_script(&mut ws, "");
        assert!(ws.save().unwrap());
    }

    #[test]
    fn non_regular_or_symlink_sidecars_surface_error_instead_of_missing() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("dir_case.http"), "GET http://a.test\n").unwrap();
        fs::create_dir(dir.path().join("dir_case.http.js")).unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("dir_case.http")).unwrap();
        assert!(matches!(ws.paired_script(), Some(Err(_))));

        #[cfg(unix)]
        {
            fs::write(dir.path().join("target.js"), "request(\"a\", {});\n").unwrap();
            fs::write(dir.path().join("link_case.http"), "GET http://a.test\n").unwrap();
            std::os::unix::fs::symlink(
                dir.path().join("target.js"),
                dir.path().join("link_case.http.js"),
            )
            .unwrap();
            ws.select(Path::new("link_case.http")).unwrap();
            assert!(matches!(ws.paired_script(), Some(Err(_))));
        }
    }

    #[test]
    fn file_and_dir_actions_protect_externally_modified_clean_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("api")).unwrap();
        fs::write(
            dir.path().join("api/p.http"),
            "### A\n# @name a\nGET http://a.test\n",
        )
        .unwrap();
        fs::write(dir.path().join("api/p.http.js"), SCRIPT).unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("api/p.http")).unwrap();
        let file_ticket = ws.prepare_file_action(Path::new("api/p.http.js")).unwrap();
        let dir_ticket = ws.prepare_dir_action(Path::new("api")).unwrap();

        // Modify the clean paired sidecar on disk; file & folder actions must refuse.
        fs::write(dir.path().join("api/p.http.js"), "// changed outside\n").unwrap();
        assert!(ws.prepare_file_action(Path::new("api/p.http.js")).is_err());
        assert!(ws.delete_file(&file_ticket).is_err());
        assert!(ws.prepare_dir_action(Path::new("api")).is_err());
        assert!(ws.delete_dir(&dir_ticket).is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join("api/p.http.js")).unwrap(),
            "// changed outside\n"
        );
    }

    #[test]
    fn broken_unnamed_block_is_refused_for_request_id() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("broken.http"), "### Broken\nGET\n").unwrap();
        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("broken.http")).unwrap();
        let rev = ws.buffer().unwrap().revision();
        assert!(ws.set_request_id(0, "fixed").is_err());
        assert_eq!(ws.buffer().unwrap().revision(), rev);
    }

    #[test]
    fn unedited_sidecar_follows_the_disk_on_send_and_refresh() {
        let (dir, mut ws) = paired_workspace();
        let sidecar = dir.path().join("p.http.js");
        let revision = script(&ws).buffer().revision();
        ws.prepare_request_by_index_with_scripts(0, true).unwrap();
        assert_eq!(
            script(&ws).buffer().revision(),
            revision,
            "unchanged file is kept"
        );

        fs::write(&sidecar, "\u{feff}// new\r\nlog(1);\r\n").unwrap();
        ws.prepare_request_by_index_with_scripts(0, true).unwrap();
        assert_eq!(script(&ws).buffer().text(), "// new\nlog(1);\n");
        assert_eq!(
            script::source_fingerprint(&fs::read_to_string(&sidecar).unwrap()),
            script(&ws).fingerprint()
        );

        fs::remove_file(&sidecar).unwrap();
        ws.refresh().unwrap();
        assert!(ws.paired_script().is_none());
        fs::write(&sidecar, SCRIPT).unwrap();
        ws.refresh().unwrap();
        assert_eq!(script(&ws).buffer().text(), SCRIPT);
    }

    #[test]
    fn file_actions_keep_the_sidecar_pairing_right() {
        let (dir, mut ws) = paired_workspace();
        edit_script(&mut ws, " y(); ");

        // Renaming the sidecar away saves it first, then unpairs it.
        let ticket = ws.prepare_file_action(Path::new("p.http.js")).unwrap();
        edit_script(&mut ws, " z(); ");
        ws.rename_file(&ticket, Path::new("other.http.js")).unwrap();
        assert!(ws.paired_script().is_none());
        assert_eq!(
            fs::read_to_string(dir.path().join("other.http.js")).unwrap(),
            edited_script(" z(); ")
        );

        // Renaming the .http file onto the sidecar's name pairs it again.
        let ticket = ws.prepare_file_action(Path::new("other.http")).unwrap();
        ws.delete_file(&ticket).unwrap();
        let ticket = ws.prepare_file_action(Path::new("p.http")).unwrap();
        ws.rename_file(&ticket, Path::new("other.http")).unwrap();
        assert_eq!(script(&ws).buffer().path(), Path::new("other.http.js"));

        let ticket = ws.prepare_file_action(Path::new("other.http.js")).unwrap();
        ws.delete_file(&ticket).unwrap();
        assert!(ws.paired_script().is_none());
        assert_eq!(ws.buffer().unwrap().path(), Path::new("other.http"));
    }

    #[test]
    fn renaming_a_folder_moves_the_sidecar_with_its_http_file() {
        let (dir, mut ws) = paired_workspace();
        fs::create_dir(dir.path().join("api")).unwrap();
        for name in ["p.http", "p.http.js"] {
            fs::rename(dir.path().join(name), dir.path().join("api").join(name)).unwrap();
        }
        ws.select(Path::new("other.http")).unwrap();
        ws.select(Path::new("api/p.http")).unwrap();
        let ticket = ws.prepare_dir_action(Path::new("api")).unwrap();
        edit_script(&mut ws, " y(); ");
        ws.rename_dir(&ticket, Path::new("v2")).unwrap();
        assert_eq!(script(&ws).buffer().path(), Path::new("v2/p.http.js"));
        assert_eq!(script(&ws).buffer().text(), edited_script(" y(); "));
    }

    #[test]
    fn switching_files_saves_the_previous_buffer() {
        let (dir, mut workspace) = workspace();
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .edit_text(|t| *t = "POST /changed\n".into());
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
            .edit_text(|t| *t = "POST /changed\n".into());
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
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .edit_text(|t| *t = "POST /mine\n".into());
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
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .edit_text(|t| *t = "POST /mine\n".into());
        assert!(workspace.select(Path::new("missing.http")).is_err());
        assert_eq!(workspace.buffer.as_ref().unwrap().text(), "POST /mine\n");
        assert!(workspace.buffer.as_ref().unwrap().is_dirty());
    }

    #[test]
    fn preparing_request_saves_and_selects_the_block_under_cursor() {
        let (dir, mut workspace) = workspace();
        let text = "### First\nGET http://localhost/first\n\n### Second\nPOST http://localhost/second\nContent-Type: text/plain\n\nhello\n";
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .edit_text(|t| *t = text.into());
        workspace.cursor_index = text.find("POST").unwrap();
        let prepared = workspace.prepare_request_with_scripts(true).unwrap();
        assert_eq!(prepared.request.method, "POST");
        assert_eq!(prepared.request.body.as_deref(), Some("hello"));
        assert_eq!(prepared.name, "Second");
        assert_eq!(fs::read_to_string(dir.path().join("a.http")).unwrap(), text);
        assert!(!workspace.buffer.as_ref().unwrap().is_dirty());
    }

    #[test]
    fn rejects_non_http_files_and_cursor_outside_requests() {
        let (dir, mut workspace) = workspace();
        fs::write(dir.path().join("notes.txt"), "GET http://localhost").unwrap();
        workspace.select(Path::new("notes.txt")).unwrap();
        assert!(workspace.prepare_request_with_scripts(true).is_err());
        workspace.select(Path::new("a.http")).unwrap();
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .edit_text(|t| *t = "# preamble\n### request\nGET http://localhost".into());
        assert!(workspace.prepare_request_with_scripts(true).is_err());
        workspace.cursor_index = "# preamble\n".len();
        assert!(workspace.prepare_request_with_scripts(true).is_ok());
    }

    #[test]
    fn request_resolution_uses_selected_env_and_never_saves_expanded_secrets() {
        let (dir, mut workspace) = workspace();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(
            dir.path().join("env/dev.env"),
            "baseUrl=http://dev\nvalue=env\ntoken=private-secret\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("env/prod.env"),
            "baseUrl=http://prod\nvalue=prod\ntoken=prod-secret\n",
        )
        .unwrap();
        workspace.refresh().unwrap();
        let source = "@value = file\n### Test\nPOST {{baseUrl}}/users\nAuthorization: Bearer {{token}}\nContent-Type: text/plain\n\n{{value}}\n";
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .edit_text(|t| *t = source.into());
        workspace.cursor_index = source.find("POST").unwrap();
        workspace
            .set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        let prepared = workspace.prepare_request_with_scripts(true).unwrap();
        assert_eq!(prepared.request.url, "http://dev/users");
        assert_eq!(prepared.request.headers[0].1, "Bearer private-secret");
        assert_eq!(prepared.request.body.as_deref(), Some("file"));
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            source
        );
        assert_eq!(workspace.buffer.as_ref().unwrap().text(), source);
        workspace
            .set_environment(Some(PathBuf::from("env/prod.env")))
            .unwrap();
        assert_eq!(
            workspace
                .prepare_request_with_scripts(true)
                .unwrap()
                .request
                .url,
            "http://prod/users"
        );
        fs::remove_file(dir.path().join("env/prod.env")).unwrap();
        workspace.refresh().unwrap();
        assert_eq!(workspace.environment_label(), "prod");
        assert!(workspace.prepare_request_with_scripts(true).is_err());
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
            .edit_text(|t| *t = "GET http://mine".into());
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
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .edit_text(|t| *t = "POST /saved\n".into());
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
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .edit_text(|t| *t = "POST /mine\n".into());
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
            .edit_text(|t| *t = "POST /changed\n".into());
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
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .edit_text(|t| *t = "GET /again\n".into());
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
            .edit_text(|t| *t = "baseUrl=http://edited\n".into());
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
            .edit_text(|t| *t = "POST /saved-before-import\n".into());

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
    fn import_postman_creates_nested_files_scripts_and_selects_env() {
        let (dir, mut workspace) = workspace();
        let col_json = r#"{
          "info": {
            "name": "Shop API",
            "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
          },
          "variable": [
            { "key": "baseUrl", "value": "https://shop.test" },
            { "key": "apiKey", "value": "super-secret" }
          ],
          "item": [
            {
              "name": "V1",
              "item": [
                {
                  "name": "Orders",
                  "item": [
                    {
                      "name": "List orders",
                      "request": { "method": "GET", "url": "{{baseUrl}}/orders" },
                      "event": [
                        { "listen": "test", "script": { "exec": ["pm.test('ok', () => {});"] } }
                      ]
                    }
                  ]
                }
              ]
            }
          ]
        }"#;
        let col = crate::postman::load_collection_str(col_json, None).unwrap();
        let opts = crate::postman::default_options(&col, None);
        let plan = crate::postman::plan_import(&col, None, &opts).unwrap();

        let summary = workspace.import_postman(&plan).unwrap();
        assert_eq!(summary.request_count, 1);
        assert_eq!(summary.http_file_count, 1);
        assert_eq!(summary.script_file_count, 1);
        assert_eq!(
            summary.first_http_file.as_deref(),
            Some(Path::new("shop-api/v1/orders.http"))
        );
        assert_eq!(
            summary.env_file.as_deref(),
            Some(Path::new("env/shop-api.env"))
        );
        assert!(summary.warning.is_none());
        assert_eq!(
            workspace.buffer.as_ref().unwrap().path(),
            Path::new("shop-api/v1/orders.http")
        );
        assert_eq!(
            workspace.selected_environment(),
            Some(Path::new("env/shop-api.env"))
        );
        assert!(dir.path().join("shop-api/v1/orders.http").is_file());
        assert!(dir.path().join("shop-api/v1/orders.http.js").is_file());
        let env_text = fs::read_to_string(dir.path().join("env/shop-api.env")).unwrap();
        assert!(env_text.contains("baseUrl=https://shop.test"));
        assert!(!env_text.contains("super-secret"));

        // Re-importing to the same destination fails collision check without overwriting.
        assert!(!workspace.validate_postman_import_plan(&plan).is_empty());
        assert!(workspace.import_postman(&plan).is_err());
    }

    #[test]
    fn import_openapi_blocks_on_failed_autosave_and_existing_file_collision() {
        let (dir, mut workspace) = workspace();
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .edit_text(|t| *t = "POST /mine\n".into());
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
        workspace
            .buffer
            .as_mut()
            .unwrap()
            .edit_text(|t| *t = source.into());
        // Cursor sits in the preamble (outside any request block).
        workspace.cursor_index = 0;

        let prepared = workspace
            .prepare_request_by_index_with_scripts(1, true)
            .unwrap();
        assert_eq!(prepared.name, "Target");
        assert_eq!(prepared.request.method, "POST");
        assert_eq!(prepared.request.url, "http://dev.test/items/42");
        assert_eq!(prepared.request.body.as_deref(), Some("hello"));
        // Autosaved before returning.
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            source
        );
        assert!(!workspace.buffer.as_ref().unwrap().is_dirty());

        // Malformed target fails cleanly, out-of-range index fails cleanly.
        assert!(
            workspace
                .prepare_request_by_index_with_scripts(0, true)
                .is_err()
        );
        assert!(
            workspace
                .prepare_request_by_index_with_scripts(2, true)
                .is_err()
        );

        // Non-.http files are rejected.
        fs::write(dir.path().join("notes.txt"), "GET http://localhost").unwrap();
        workspace.select(Path::new("notes.txt")).unwrap();
        assert!(
            workspace
                .prepare_request_by_index_with_scripts(0, true)
                .is_err()
        );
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
        let err = format!(
            "{:#}",
            workspace
                .prepare_request_by_index_with_scripts(0, true)
                .unwrap_err()
        );
        assert!(
            err.contains("'getToken' in auth/login.http has not been run yet"),
            "{err}"
        );

        // Prepare getToken and record its response.
        workspace.select(Path::new("auth/login.http")).unwrap();
        let login = workspace
            .prepare_request_by_index_with_scripts(0, true)
            .unwrap();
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
        };
        let dev_gen = workspace.session_generation();
        assert!(workspace.record_named_response_in_session(
            dev_gen,
            &login.workspace_root,
            login.file_path.clone(),
            login.request_id.clone().unwrap(),
            &fake_response,
        ));

        // Now users.http resolves Authorization: Bearer dev-jwt-123.
        workspace.select(Path::new("users.http")).unwrap();
        let users = workspace
            .prepare_request_by_index_with_scripts(0, true)
            .unwrap();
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
        assert!(!workspace.record_named_response_in_session(
            dev_gen,
            &login.workspace_root,
            login.file_path.clone(),
            login.request_id.clone().unwrap(),
            &fake_response,
        ));
        assert!(workspace.cached_responses().is_empty());

        // Switching workspace clears the cache and rejects stale in-flight responses.
        let prod_gen = workspace.session_generation();
        assert!(workspace.record_named_response_in_session(
            prod_gen,
            &login.workspace_root,
            PathBuf::from("auth/token.http"),
            "getToken".into(),
            &fake_response,
        ));
        assert_eq!(workspace.cached_responses().len(), 1);
        let other = tempfile::tempdir().unwrap();
        workspace.open(other.path()).unwrap();
        assert!(workspace.cached_responses().is_empty());
        assert!(!workspace.record_named_response_in_session(
            prod_gen,
            &login.workspace_root,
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
            .edit_text(|t| *t = "baseUrl=http://dev\nnewKey=hello\n".into());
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
        assert!(
            workspace
                .prepare_request_with_scripts(true)
                .unwrap()
                .script
                .is_none()
        );

        workspace.select(Path::new("users.http")).unwrap();
        let with_script = workspace.prepare_request_with_scripts(true).unwrap();
        #[cfg(feature = "scripting")]
        {
            let plan = with_script.script.expect("sidecar plan should attach");
            assert_eq!(plan.path, PathBuf::from("users.http.js"));
            assert_eq!(plan.limits.timeout, std::time::Duration::from_millis(750));

            // Disabling scripts bypasses sidecar loading and validation even for invalid sidecars.
            fs::write(dir.path().join("users.http.js"), [0xff, 0xfe]).unwrap();
            assert!(workspace.prepare_request_with_scripts(true).is_err());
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
            assert!(
                workspace
                    .prepare_request_with_scripts(true)
                    .unwrap()
                    .script
                    .is_none()
            );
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
        let dev_gen = workspace.session_generation();
        assert!(
            workspace
                .apply_script_overlay_in_session(
                    dev_gen,
                    &root,
                    &[OverlayOp::Set {
                        name: "token".into(),
                        value: "{{literal_not_expanded}}".into(),
                    }],
                )
                .unwrap()
        );
        assert!(workspace.env_names().unwrap().contains("token"));
        workspace.select(Path::new("users.http")).unwrap();
        let prepared = workspace.prepare_request_with_scripts(true).unwrap();
        assert_eq!(
            prepared.request.headers,
            [(
                "Authorization".into(),
                "Bearer {{literal_not_expanded}}".into()
            )]
        );

        // Stale snapshot (wrong session generation) is ignored.
        assert!(
            !workspace
                .apply_script_overlay_in_session(
                    dev_gen.wrapping_add(1),
                    &root,
                    &[OverlayOp::Set {
                        name: "leaked".into(),
                        value: "nope".into(),
                    }],
                )
                .unwrap()
        );
        assert!(
            !workspace
                .script_vars()
                .as_values_ref()
                .contains_key("leaked")
        );

        // Environment switch clears script_vars and removes them from env_names.
        workspace
            .set_environment(Some(PathBuf::from("env/prod.env")))
            .unwrap();
        assert!(workspace.script_vars().is_empty());
        assert!(!workspace.env_names().unwrap().contains("token"));

        // Deleting the selected environment file also clears script_vars.
        let prod_gen = workspace.session_generation();
        workspace
            .apply_script_overlay_in_session(
                prod_gen,
                &root,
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
        // Malformed .env.local is ignored; malformed env/bad.env surfaces via env_names_error.
        fs::write(dir.path().join(".env.local"), "NOT_AN_ASSIGNMENT\n").unwrap();
        fs::write(dir.path().join("env/bad.env"), "BROKEN_LINE\n").unwrap();
        fs::write(dir.path().join("api.http"), "GET https://api.test\n").unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        assert_eq!(
            ws.root(),
            Some(dir.path().canonicalize().unwrap().as_path())
        );
        assert!(ws.env_names().is_some());
        assert!(ws.env_names_error().is_none());

        // Switching to malformed `env/bad.env` still commits the env switch and records the error.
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

    #[test]
    fn create_sidecar_for_http_rejects_non_http_paths() {
        let (_dir, mut ws) = workspace();
        let err = ws
            .create_sidecar_for_http(Path::new("notes.txt"))
            .unwrap_err();
        assert!(
            format!("{err:#}").contains(".http"),
            "expected .http validation error, got: {err:#}"
        );
    }

    #[test]
    fn removing_session_entries_bumps_generation_only_when_present() {
        let (_dir, mut ws) = workspace();
        let root = ws.root().unwrap().to_path_buf();
        let initial_gen = ws.session_generation();
        assert!(
            ws.apply_script_overlay_in_session(
                initial_gen,
                &root,
                &[OverlayOp::Set {
                    name: "token".into(),
                    value: "abc".into(),
                }],
            )
            .unwrap()
        );
        let dummy = HttpResponse {
            status: 200,
            reason: "OK".into(),
            url: "https://api.test".into(),
            elapsed: std::time::Duration::from_millis(1),
            headers: vec![],
            body: b"ok".to_vec(),
            pretty_json: None,
            json_tree: None,
            format: crate::response_format::ResponseFormat::Plain,
            prepared: None,
        };
        assert!(ws.record_named_response_in_session(
            initial_gen,
            &root,
            PathBuf::from("api.http"),
            "ping".into(),
            &dummy,
        ));

        let gen_before_missing_var = ws.session_generation();
        assert!(!ws.remove_script_var("missing"));
        assert_eq!(ws.session_generation(), gen_before_missing_var);

        assert!(ws.remove_script_var("token"));
        let gen_after_var = ws.session_generation();
        assert_ne!(gen_after_var, gen_before_missing_var);

        assert!(!ws.remove_cached_response(Path::new("api.http"), "missing"));
        assert_eq!(ws.session_generation(), gen_after_var);

        assert!(ws.remove_cached_response(Path::new("api.http"), "ping"));
        assert_ne!(ws.session_generation(), gen_after_var);
    }

    #[test]
    fn export_request_as_curl_handles_template_resolved_secrets_and_no_autosave() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("env")).unwrap();
        fs::create_dir_all(root.join("templates")).unwrap();
        fs::write(
            root.join("env/dev.env"),
            "baseUrl=https://api.example.test\napi_token=super-secret-env-tok\n",
        )
        .unwrap();
        fs::write(
            root.join("templates/body.json"),
            r#"{"user":"{{who}}","env":"dev"}"#,
        )
        .unwrap();
        let http_text = concat!(
            "@who = Ada\n",
            "@authHeader = Bearer {{api_token}}\n",
            "### Public\n",
            "POST {{baseUrl}}/items\n",
            "Content-Type: application/json\n\n",
            "<@ ./templates/body.json\n",
            "### Secret\n",
            "GET {{baseUrl}}/me\n",
            "Authorization: {{authHeader}}\n",
            "### Missing\n",
            "GET {{baseUrl}}/{{nope}}\n",
            "Authorization: Bearer {{api_token}}\n",
        );
        fs::write(root.join("api.http"), http_text).unwrap();

        let mut ws = Workspace::default();
        ws.open(root).unwrap();
        ws.set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        ws.select(Path::new("api.http")).unwrap();

        // Make an unsaved edit — export must reflect it without saving to disk.
        ws.buffer_mut()
            .unwrap()
            .edit_text(|t| *t = t.replace("@who = Ada", "@who = Grace"));

        // Template mode preserves {{...}} and <@ template path.
        let tpl = ws.export_request_as_curl(Some(0), false).unwrap();
        assert!(!tpl.used_secrets);
        assert!(tpl.command.contains("{{baseUrl}}/items"));
        assert!(
            tpl.command
                .contains("--data-binary '@./templates/body.json'")
        );

        // Resolved non-secret request expands template and variables with used_secrets == false.
        let pub_res = ws.export_request_as_curl(Some(0), true).unwrap();
        assert!(!pub_res.used_secrets);
        assert!(pub_res.command.contains("https://api.example.test/items"));
        assert!(pub_res.command.contains(r#"{"user":"Grace","env":"dev"}"#));
        // Unsaved edit was NOT written to disk.
        assert_eq!(
            fs::read_to_string(root.join("api.http")).unwrap(),
            http_text
        );

        // Resolved transitive secret marks used_secrets == true.
        let sec_res = ws.export_request_as_curl(Some(1), true).unwrap();
        assert!(sec_res.used_secrets);
        assert!(
            sec_res
                .command
                .contains("Authorization: Bearer super-secret-env-tok")
        );

        // Resolution error never leaks secret values.
        let err = format!(
            "{:#}",
            ws.export_request_as_curl(Some(2), true).unwrap_err()
        );
        assert!(err.contains("nope"), "{err}");
        assert!(!err.contains("super-secret-env-tok"), "{err}");

        // Direct session secret also marks used_secrets == true.
        let session_gen = ws.session_generation();
        let ws_root = ws.root().unwrap().to_path_buf();
        ws.apply_script_overlay_in_session(
            session_gen,
            &ws_root,
            &[OverlayOp::Set {
                name: "api_token".into(),
                value: "session-secret-xyz".into(),
            }],
        )
        .unwrap();
        let sess_res = ws.export_request_as_curl(Some(1), true).unwrap();
        assert!(sess_res.used_secrets);
        assert!(
            sess_res
                .command
                .contains("Authorization: Bearer session-secret-xyz")
        );
    }

    #[test]
    fn create_http_file_with_contents_enforces_safety_and_creates_parents() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("existing.http"), "GET https://example.test\n").unwrap();

        let mut ws = Workspace::default();
        ws.open(root).unwrap();

        // Rejects non-.http, collisions, traversal, and .git/.reqdeck.
        assert!(ws.validate_new_http_file_path(Path::new("")).is_err());
        assert!(
            ws.validate_new_http_file_path(Path::new("notes.txt"))
                .is_err()
        );
        assert!(
            ws.validate_new_http_file_path(Path::new("existing.http"))
                .is_err()
        );
        assert!(
            ws.validate_new_http_file_path(Path::new("../escape.http"))
                .is_err()
        );
        assert!(
            ws.validate_new_http_file_path(Path::new(".git/evil.http"))
                .is_err()
        );
        assert!(
            ws.validate_new_http_file_path(Path::new(".reqdeck/meta.http"))
                .is_err()
        );

        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(), root.join("link")).unwrap();
            assert!(
                ws.validate_new_http_file_path(Path::new("link/new.http"))
                    .is_err()
            );
        }

        // Creates missing safe parent directories and opens the new buffer.
        let warn = ws
            .create_http_file_with_contents(
                Path::new("imported/sub/users.http"),
                "### List\nGET https://example.test/users\n",
            )
            .unwrap();
        assert!(warn.is_none(), "{warn:?}");
        assert_eq!(
            ws.buffer().unwrap().path(),
            Path::new("imported/sub/users.http")
        );
        assert_eq!(
            fs::read_to_string(root.join("imported/sub/users.http")).unwrap(),
            "### List\nGET https://example.test/users\n"
        );
    }
}
