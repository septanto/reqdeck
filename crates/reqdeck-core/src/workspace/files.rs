use super::Workspace;
use crate::{
    editor::{EditorBuffer, SyntaxKind},
    file_ops::{self, DirTicket, FileTicket},
    fs_safe::PathMutation,
    openapi::{ImportPlan, ImportSummary},
    postman::{PlannedFileKind, PostmanImportPlan, PostmanImportSummary},
};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

impl Workspace {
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

    pub(super) fn refresh_warning(&mut self, success: &str) -> Option<String> {
        self.refresh()
            .err()
            .map(|error| format!("{success}, but explorer refresh failed: {error:#}"))
    }

    pub fn create_file(&mut self, path: &Path) -> Result<Option<String>> {
        self.create_file_with_contents(path, "")
    }

    fn open_created_file(&mut self, root: &Path, path: &Path, prefix: &str) -> Option<String> {
        match EditorBuffer::load(root, path) {
            Ok(buffer) => {
                self.set_buffer(Some(buffer));
                None
            }
            Err(error) => Some(format!("{prefix}: {error:#}")),
        }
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
        let load_warning =
            self.open_created_file(&root, path, "File created, but could not open it");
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
        let load_warning =
            self.open_created_file(&root, path, "File created, but could not open it");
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

        let load_warning = first_http_file.and_then(|first_path| {
            let prefix = format!(
                "Imported files, but could not open {}",
                first_path.display()
            );
            self.open_created_file(&root, first_path, &prefix)
        });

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
