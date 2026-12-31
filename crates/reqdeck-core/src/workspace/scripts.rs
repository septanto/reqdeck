use super::{EditorParts, RequestIdRename, Workspace, check_request_id};
use crate::{
    editor::{EditorBuffer, SyntaxKind},
    file_ops, fs_safe, parser,
    script::{self, hooks::HookSlot, paired::PairedScript},
};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

impl Workspace {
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

    pub(super) fn script_is_dirty(&self) -> bool {
        matches!(&self.script, Some(Ok(script)) if script.buffer().is_dirty())
    }

    pub(super) fn script_path(&self) -> Option<&Path> {
        self.script.as_ref().map(|script| match script {
            Ok(script) => script.buffer().path(),
            Err(error) => error.path.as_path(),
        })
    }

    /// Split-borrow the active mutable buffer alongside its sidecar and the read-only in-memory
    /// response cache.
    pub fn editor_parts_mut(&mut self) -> EditorParts<'_> {
        EditorParts {
            root: self.root.as_deref(),
            selected_environment: self.session.selected_environment(),
            env_names_revision: self.env_names_revision,
            script_vars: self.session.script_vars(),
            buffer: self.buffer.as_mut(),
            script: self.script.as_ref().map(Result::as_ref),
            cached_responses: self.session.cached_responses(),
        }
    }

    /// Replace the open file, and open its sidecar with it. Save both buffers first.
    pub(super) fn set_buffer(&mut self, buffer: Option<EditorBuffer>) {
        self.buffer = buffer;
        self.cursor_index = 0;
        self.sync_script();
    }

    /// Bring the paired sidecar in line with the open file and with the disk. Unsaved edits to
    /// the sidecar are always kept; saving reports the conflict instead.
    pub(super) fn sync_script(&mut self) {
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
}
