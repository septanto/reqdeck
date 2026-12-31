use super::{PreparedRequest, SourceRequestContext, Workspace, prepare_request_from_source};
use crate::{editor::SyntaxKind, env, fs_safe, parser};
use anyhow::{Context, Result, bail};
use std::path::Path;

impl Workspace {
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
}
