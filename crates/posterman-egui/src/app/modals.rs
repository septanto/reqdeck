use super::{PostermanApp, response_cache::RequestIdentity};
use crate::{
    file_dialog::{DialogAction, FileDialog, FileOperation},
    finder::{FileFinder, FinderAction},
    import_dialog::{ImportAction, ImportDialog},
    theme,
};
use eframe::egui;
use posterman_core::workspace::PreparedRequest;
use std::path::{Path, PathBuf};

pub(super) struct PendingTrustRequest {
    pub prepared: PreparedRequest,
    pub identity: Option<RequestIdentity>,
    pub origin_prefix: String,
    pub environment_label: String,
    pub block_index: Option<usize>,
    pub buffer_path: Option<PathBuf>,
}

pub(super) enum ActiveModal {
    Finder(Box<FileFinder>),
    FileDialog(FileDialog),
    Import(Box<ImportDialog>),
    TrustScripts(Box<PendingTrustRequest>),
    OpenPath(String),
    CloseFailed,
}

impl PostermanApp {
    pub(super) fn sync_file_operation_state(&mut self, op: &FileOperation, dest: &Path) {
        match op {
            FileOperation::Create => self.cards.on_file_opened(dest),
            FileOperation::CreateDir => {}
            FileOperation::Rename(ticket) => {
                self.cards.on_file_renamed(&ticket.path, dest);
                self.state.on_file_renamed(&ticket.path, dest);
                self.panel_cache.rename_file(&ticket.path, dest);
                self.retarget_response_path(&ticket.path, dest);
                if let Some((sending_path, _)) = &mut self.sending_block
                    && *sending_path == ticket.path
                {
                    *sending_path = dest.to_path_buf();
                }
                if let Some(worker) = &mut self.http_worker
                    && worker.file_path == ticket.path
                {
                    worker.file_path = dest.to_path_buf();
                }
                if let Some(jump) = &mut self.pending_raw_jump
                    && jump.path == ticket.path
                {
                    jump.path = dest.to_path_buf();
                }
                if let Some(entry) = self.last_http_block.remove(&ticket.path) {
                    self.last_http_block.insert(dest.to_path_buf(), entry);
                }
            }
            FileOperation::RenameDir(ticket) => {
                self.cards.on_dir_renamed(&ticket.path, dest);
                self.state.on_dir_renamed(&ticket.path, dest);
                self.explorer_ui.on_dir_renamed(&ticket.path, dest);
                self.panel_cache.rename_dir(&ticket.path, dest);
                self.retarget_response_dir(&ticket.path, dest);
                if let Some((sending_path, _)) = &mut self.sending_block
                    && let Ok(rest) = sending_path.strip_prefix(&ticket.path)
                {
                    *sending_path = dest.join(rest);
                }
                if let Some(worker) = &mut self.http_worker
                    && let Ok(rest) = worker.file_path.strip_prefix(&ticket.path)
                {
                    worker.file_path = dest.join(rest);
                }
                if let Some(jump) = &mut self.pending_raw_jump
                    && let Ok(rest) = jump.path.strip_prefix(&ticket.path)
                {
                    jump.path = dest.join(rest);
                }
                let old_keys: Vec<PathBuf> = self
                    .last_http_block
                    .keys()
                    .filter(|p| p.starts_with(&ticket.path))
                    .cloned()
                    .collect();
                for old_path in old_keys {
                    if let Some(entry) = self.last_http_block.remove(&old_path)
                        && let Ok(rest) = old_path.strip_prefix(&ticket.path)
                    {
                        self.last_http_block.insert(dest.join(rest), entry);
                    }
                }
            }
            FileOperation::Delete(ticket) => {
                self.cards.on_file_deleted(&ticket.path);
                self.state.on_file_deleted(&ticket.path);
                self.panel_cache.remove_file(&ticket.path);
                self.forget_response_path(&ticket.path, false);
                self.last_http_block.remove(&ticket.path);
                if self
                    .sending_block
                    .as_ref()
                    .is_some_and(|(path, _)| *path == ticket.path)
                {
                    self.sending_block = None;
                }
                if self
                    .pending_raw_jump
                    .as_ref()
                    .is_some_and(|jump| jump.path == ticket.path)
                {
                    self.pending_raw_jump = None;
                }
            }
            FileOperation::DeleteDir(ticket) => {
                self.cards.on_dir_deleted(&ticket.path);
                self.state.on_dir_deleted(&ticket.path);
                self.explorer_ui.on_dir_deleted(&ticket.path);
                self.panel_cache.remove_dir(&ticket.path);
                self.forget_response_path(&ticket.path, true);
                self.last_http_block
                    .retain(|path, _| !path.starts_with(&ticket.path));
                if self
                    .sending_block
                    .as_ref()
                    .is_some_and(|(path, _)| path.starts_with(&ticket.path))
                {
                    self.sending_block = None;
                }
                if self
                    .pending_raw_jump
                    .as_ref()
                    .is_some_and(|jump| jump.path.starts_with(&ticket.path))
                {
                    self.pending_raw_jump = None;
                }
            }
        }
    }

    pub(super) fn show_active_modal(&mut self, ctx: &egui::Context) {
        let Some(modal) = self.modal.take() else {
            return;
        };
        match modal {
            ActiveModal::Finder(mut finder) => match finder.show(ctx) {
                Some(FinderAction::Open(path)) => match self.open_file(&path) {
                    Ok(()) => self.report(Ok(()), "File opened · previous buffer saved"),
                    Err(error) => {
                        finder.error = Some(format!("{error:#}"));
                        self.modal = Some(ActiveModal::Finder(finder));
                    }
                },
                Some(FinderAction::Cancel) => self.focus_editor = true,
                None => self.modal = Some(ActiveModal::Finder(finder)),
            },
            ActiveModal::FileDialog(mut dialog) => match dialog.show(ctx) {
                Some(DialogAction::Apply(path)) => {
                    let old_id = self
                        .workspace
                        .buffer()
                        .map(|buffer| egui::Id::new((self.workspace.root(), &buffer.path)));
                    let renaming_active = match &dialog.operation {
                        FileOperation::Rename(ticket) => self
                            .workspace
                            .buffer()
                            .is_some_and(|buffer| buffer.path == ticket.path),
                        FileOperation::RenameDir(ticket) => self
                            .workspace
                            .buffer()
                            .is_some_and(|buffer| buffer.path.starts_with(&ticket.path)),
                        _ => false,
                    };
                    let (result, message) = match &dialog.operation {
                        FileOperation::Create => {
                            (self.workspace.create_file(&path), "File created")
                        }
                        FileOperation::CreateDir => {
                            (self.workspace.create_dir(&path), "Folder created")
                        }
                        FileOperation::Rename(ticket) => {
                            (self.workspace.rename_file(ticket, &path), "File renamed")
                        }
                        FileOperation::RenameDir(ticket) => {
                            (self.workspace.rename_dir(ticket, &path), "Folder renamed")
                        }
                        FileOperation::Delete(ticket) => {
                            (self.workspace.delete_file(ticket), "File deleted")
                        }
                        FileOperation::DeleteDir(ticket) => {
                            (self.workspace.delete_dir(ticket), "Folder deleted")
                        }
                    };
                    match result {
                        Ok(warning) => {
                            self.sync_file_operation_state(&dialog.operation, &path);
                            self.flush_state();
                            if renaming_active
                                && let Some(old_id) = old_id
                                && let Some(state) =
                                    egui::text_edit::TextEditState::load(ctx, old_id)
                                && let Some(buffer) = self.workspace.buffer()
                            {
                                state.store(
                                    ctx,
                                    egui::Id::new((self.workspace.root(), &buffer.path)),
                                );
                            }
                            self.status = message.into();
                            self.error = warning;
                            self.focus_editor = true;
                        }
                        Err(error) => {
                            dialog.error = Some(format!("{error:#}"));
                            self.modal = Some(ActiveModal::FileDialog(dialog));
                        }
                    }
                }
                Some(DialogAction::Cancel) => self.focus_editor = true,
                None => self.modal = Some(ActiveModal::FileDialog(dialog)),
            },
            ActiveModal::Import(mut dialog) => match dialog.show(ctx, &self.workspace) {
                Some(ImportAction::Import(plan)) => {
                    let target_folder = dialog.target_folder.trim().to_owned();
                    match self.workspace.import_openapi(&plan) {
                        Ok(summary) => {
                            let ep_noun = if summary.endpoint_count == 1 {
                                "endpoint"
                            } else {
                                "endpoints"
                            };
                            let file_noun = if summary.http_file_count == 1 {
                                "file"
                            } else {
                                "files"
                            };
                            let folder_display = if target_folder.ends_with('/') {
                                target_folder
                            } else {
                                format!("{target_folder}/")
                            };
                            self.status = match &summary.env_file {
                                Some(env_path) => format!(
                                    "Imported {} {ep_noun} into {folder_display} ({} {file_noun} + {})",
                                    summary.endpoint_count,
                                    summary.http_file_count,
                                    env_path.display()
                                ),
                                None => format!(
                                    "Imported {} {ep_noun} into {folder_display} ({} {file_noun})",
                                    summary.endpoint_count, summary.http_file_count
                                ),
                            };
                            if let Some(first) = &summary.first_http_file {
                                self.cards.on_file_opened(first);
                                self.pending_raw_jump = None;
                            }
                            self.error = summary.warning;
                            self.focus_editor = true;
                        }
                        Err(error) => {
                            dialog.recompute_plan(&self.workspace);
                            dialog.error = Some(format!("{error:#}"));
                            self.modal = Some(ActiveModal::Import(dialog));
                        }
                    }
                }
                Some(ImportAction::Cancel) => self.focus_editor = true,
                None => self.modal = Some(ActiveModal::Import(dialog)),
            },
            ActiveModal::TrustScripts(mut pending) => {
                enum TrustChoice {
                    Trust,
                    SendWithout,
                    ViewScript,
                    Cancel,
                }
                let mut choice = None;
                let escape = ctx
                    .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                let ws_display = pending.prepared.workspace_root.display().to_string();
                let sidecar_display = pending
                    .prepared
                    .script
                    .as_ref()
                    .map(|plan| plan.posix_path())
                    .unwrap_or_default();
                let (_, should_close) = theme::show_modal(
                    ctx,
                    "trust_workspace_scripts",
                    500.0,
                    240.0,
                    "Trust scripts in this workspace?",
                    false,
                    |ui, p| {
                        ui.label(
                            egui::RichText::new(
                                "This request has a JavaScript sidecar that will run before and after sending:",
                            )
                            .color(p.text),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(&sidecar_display)
                                .monospace()
                                .strong()
                                .color(p.accent),
                        );
                        ui.label(
                            egui::RichText::new(format!("Workspace: {ws_display}"))
                                .small()
                                .monospace()
                                .color(p.weak),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(
                                "Scripts run in a sandboxed JS runtime, but scripts are not a data boundary. They can read every variable available to this workspace, including .env.local secrets, process environment variables, and cached response values, and they can modify the outgoing request's URL, headers, and body.",
                            )
                            .small()
                            .color(p.warning),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(
                                "Trust applies to any .http.js sidecar added to this workspace later, including via git pull. Scripts only run when you send a request. Trust is saved in user-local state.json and can be revoked anytime from the Workspace menu.",
                            )
                            .small()
                            .color(p.weak),
                        );
                        ui.add_space(10.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui.add(theme::primary(p, "Trust scripts")).clicked() {
                                choice = Some(TrustChoice::Trust);
                            }
                            if ui.button("Send without scripts").clicked() {
                                choice = Some(TrustChoice::SendWithout);
                            }
                            if ui.button("View script").clicked() {
                                choice = Some(TrustChoice::ViewScript);
                            }
                            if ui.button("Cancel").clicked() {
                                choice = Some(TrustChoice::Cancel);
                            }
                        });
                    },
                );
                if choice.is_none() && (escape || should_close) {
                    choice = Some(TrustChoice::Cancel);
                }
                match choice {
                    Some(TrustChoice::Trust) => {
                        self.state.trust_workspace(&pending.prepared.workspace_root);
                        self.flush_state();
                        self.launch_prepared_request(ctx, *pending);
                    }
                    Some(TrustChoice::SendWithout) => {
                        pending.prepared.script = None;
                        pending.prepared.script_context = None;
                        self.launch_prepared_request(ctx, *pending);
                    }
                    Some(TrustChoice::ViewScript) => {
                        if let Some(plan) = pending.prepared.script {
                            let res = self.open_file(&plan.path);
                            self.report(res, "Opened sidecar script");
                        }
                    }
                    Some(TrustChoice::Cancel) => {
                        self.status = "Request cancelled · workspace scripts not trusted".into();
                    }
                    None => {
                        self.modal = Some(ActiveModal::TrustScripts(pending));
                    }
                }
            }
            ActiveModal::OpenPath(mut path) => {
                let mut open = false;
                let mut cancel = ctx
                    .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                let (_, should_close) = theme::show_modal(
                    ctx,
                    "open_workspace_path",
                    480.0,
                    200.0,
                    "Open workspace path",
                    false,
                    |ui, p| {
                        ui.label(
                            egui::RichText::new(
                                "Enter a folder path (absolute, or relative to the launch directory).",
                            )
                            .color(p.weak),
                        );
                        let response = ui.add(
                            egui::TextEdit::singleline(&mut path)
                                .id_salt("open_workspace_path_input")
                                .desired_width(f32::INFINITY),
                        );
                        if !response.has_focus() && ctx.memory(|memory| memory.focused().is_none())
                        {
                            response.request_focus();
                        }
                        open = response.lost_focus()
                            && ui.input(|input| input.key_pressed(egui::Key::Enter));
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            open |= ui.add(theme::primary(p, "Open")).clicked();
                            cancel |= ui.button("Cancel").clicked();
                        });
                    },
                );
                if should_close {
                    cancel = true;
                }
                if open {
                    let target = PathBuf::from(path.as_str());
                    let result = if target.as_os_str().is_empty() {
                        Err(anyhow::anyhow!("Enter a workspace folder path"))
                    } else {
                        self.open_workspace(&target)
                    };
                    if result.is_err() {
                        self.modal = Some(ActiveModal::OpenPath(path));
                    }
                    self.report(result, "Workspace opened");
                } else if !cancel {
                    self.modal = Some(ActiveModal::OpenPath(path));
                }
            }
            ActiveModal::CloseFailed => {
                let mut keep_open = true;
                let (_, should_close) = theme::show_modal(
                    ctx,
                    "close_save_failed",
                    440.0,
                    200.0,
                    "Could not save before closing",
                    true,
                    |ui, p| {
                        ui.label(
                            egui::RichText::new(
                                "Your edits are still in the buffer. Keep editing to recover them,",
                            )
                            .color(p.text),
                        );
                        ui.label(
                            egui::RichText::new("or explicitly discard them to close Posterman.")
                                .color(p.text),
                        );
                        ui.add_space(4.0);
                        if ui.button("Copy buffer to clipboard").clicked()
                            && let Some(buffer) = self.workspace.buffer()
                        {
                            ctx.copy_text(buffer.text.clone());
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.add(theme::primary(p, "Keep editing")).clicked() {
                                keep_open = false;
                            }
                            if ui
                                .add(theme::danger(p, "Discard edits and close"))
                                .clicked()
                            {
                                self.discard_on_exit = true;
                                keep_open = false;
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        });
                    },
                );
                if keep_open && !should_close {
                    self.modal = Some(ActiveModal::CloseFailed);
                }
            }
        }
    }
}
