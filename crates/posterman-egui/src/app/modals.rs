use super::{PostermanApp, response_cache::RequestIdentity};
use crate::{
    auth_modal::{AuthSecretAction, AuthSecretHttpUpdate, AuthSecretModal},
    file_dialog::{DialogAction, FileDialog, FileOperation},
    finder::{FileFinder, FinderAction},
    fonts,
    fonts_dialog::FontsDialog,
    import_dialog::{ImportAction, ImportDialog},
    theme,
};
use eframe::egui;
use posterman_core::{auth, parser, workspace::PreparedRequest};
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
    Fonts(Box<FontsDialog>),
    AuthSecret(Box<AuthSecretModal>),
    TrustScripts(Box<PendingTrustRequest>),
    OpenPath {
        path: String,
        needs_focus: bool,
        error: Option<String>,
    },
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
                self.session.on_file_renamed(&ticket.path, dest);
                if let Some(jump) = &mut self.pending_raw_jump
                    && jump.path == ticket.path
                {
                    jump.path = dest.to_path_buf();
                }
            }
            FileOperation::RenameDir(ticket) => {
                self.cards.on_dir_renamed(&ticket.path, dest);
                self.state.on_dir_renamed(&ticket.path, dest);
                self.explorer_ui.on_dir_renamed(&ticket.path, dest);
                self.session.on_dir_renamed(&ticket.path, dest);
                if let Some(jump) = &mut self.pending_raw_jump
                    && let Ok(rest) = jump.path.strip_prefix(&ticket.path)
                {
                    jump.path = dest.join(rest);
                }
            }
            FileOperation::Delete(ticket) => {
                self.cards.on_file_deleted(&ticket.path);
                self.state.on_file_deleted(&ticket.path);
                self.session.on_file_deleted(&ticket.path);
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
                self.session.on_dir_deleted(&ticket.path);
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
                        .map(|buffer| egui::Id::unique((self.workspace.root(), buffer.path())));
                    let renaming_active = match &dialog.operation {
                        FileOperation::Rename(ticket) => self
                            .workspace
                            .buffer()
                            .is_some_and(|buffer| buffer.path() == ticket.path),
                        FileOperation::RenameDir(ticket) => self
                            .workspace
                            .buffer()
                            .is_some_and(|buffer| buffer.path().starts_with(&ticket.path)),
                        _ => false,
                    };
                    let session_gen_before = self.workspace.session_generation();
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
                            if self.workspace.session_generation() != session_gen_before {
                                self.session.reset_for_session_change(false);
                            }
                            self.flush_state();
                            if renaming_active
                                && let Some(old_id) = old_id
                                && let Some(state) =
                                    egui::text_edit::TextEditState::load(ctx, old_id)
                                && let Some(buffer) = self.workspace.buffer()
                            {
                                state.store(
                                    ctx,
                                    egui::Id::unique((self.workspace.root(), buffer.path())),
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
                    let session_gen_before = self.workspace.session_generation();
                    match self.workspace.import_openapi(&plan) {
                        Ok(summary) => {
                            if self.workspace.session_generation() != session_gen_before {
                                self.session.reset_for_session_change(false);
                            }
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
            ActiveModal::Fonts(mut dialog) => {
                let catalog = fonts::poll_system_catalog(ctx);
                let outcome = dialog.show(ctx, &mut self.fonts, catalog);
                if outcome.family_changed {
                    if self.fonts.mono_family.is_none() {
                        let _ = fonts::apply(ctx, &self.fonts, None);
                        self.pending_custom_fonts = false;
                        self.record_font_warning(None);
                        dialog.warning = None;
                    } else if let Some(cat) = catalog {
                        let report = fonts::apply(ctx, &self.fonts, Some(cat));
                        let warning = report.warning_message();
                        self.pending_custom_fonts = false;
                        self.record_font_warning(warning.clone());
                        dialog.warning = warning;
                    } else {
                        let interim = posterman_core::state::FontPreferences {
                            ui_font: self.fonts.ui_font,
                            mono_family: None,
                            editor_font_size: self.fonts.editor_font_size,
                        };
                        let _ = fonts::apply(ctx, &interim, None);
                        self.pending_custom_fonts = true;
                    }
                } else if !self.pending_custom_fonts && dialog.warning != self.font_warning {
                    dialog.warning = self.font_warning.clone();
                }
                if outcome.size_changed {
                    self.apply_theme(ctx);
                }
                if outcome.persist {
                    self.persist_ui_preferences();
                }
                if outcome.close {
                    self.focus_editor = true;
                } else {
                    self.modal = Some(ActiveModal::Fonts(dialog));
                }
            }
            ActiveModal::AuthSecret(mut dialog) => match dialog.show(ctx) {
                Some(AuthSecretAction::Save {
                    var_name,
                    secret_value,
                    http_update,
                }) => match self
                    .workspace
                    .save_env_local_secret(&var_name, &secret_value)
                {
                    Ok(created) => {
                        self.caches.clear();
                        if let Some(AuthSecretHttpUpdate::ReplaceCardSecret {
                            file_path,
                            block_index,
                            auth_config,
                            slot,
                        }) = http_update
                        {
                            let next_cfg = auth_config.with_placeholder(slot, &var_name);
                            if let auth::AuthConfig::ApiKey(ref api_cfg) = next_cfg {
                                self.cards.update_explicit_api_key(
                                    &file_path,
                                    block_index,
                                    api_cfg.clone(),
                                );
                            }
                            if let Some(buffer) = self.workspace.buffer_mut()
                                && buffer.path() == file_path.as_path()
                            {
                                buffer.edit_text_if_changed(|_, text| {
                                    let doc = parser::parse_document(text);
                                    let changed = doc.blocks.get(block_index).is_some_and(|blk| {
                                        auth::apply_auth(
                                            text,
                                            blk,
                                            Some(&auth_config),
                                            Some(&next_cfg),
                                        )
                                    });
                                    ((), changed)
                                });
                            }
                        }
                        self.error = None;
                        self.status = if created {
                            format!("Created .env.local and saved {var_name}")
                        } else {
                            format!("Saved {var_name} to .env.local")
                        };
                        ctx.request_repaint();
                    }
                    Err(error) => {
                        dialog.error = Some(format!("{error:#}"));
                        self.modal = Some(ActiveModal::AuthSecret(dialog));
                    }
                },
                Some(AuthSecretAction::Cancel) => {}
                None => self.modal = Some(ActiveModal::AuthSecret(dialog)),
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
            ActiveModal::OpenPath {
                mut path,
                mut needs_focus,
                mut error,
            } => {
                let mut open = false;
                let mut cancel = ctx
                    .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                let (_, should_close) = theme::show_modal(
                    ctx,
                    "open_workspace_path",
                    480.0,
                    220.0,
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
                        if needs_focus {
                            response.request_focus();
                            needs_focus = false;
                        }
                        if response.changed() {
                            error = None;
                        }
                        open = response.lost_focus()
                            && ui.input(|input| input.key_pressed(egui::Key::Enter));
                        if let Some(err) = &error {
                            ui.add_space(4.0);
                            ui.colored_label(p.danger, err);
                        }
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
                    match result {
                        Ok(()) => self.report(Ok(()), "Workspace opened"),
                        Err(err) => {
                            self.modal = Some(ActiveModal::OpenPath {
                                path,
                                needs_focus: true,
                                error: Some(format!("{err:#}")),
                            });
                        }
                    }
                } else if !cancel {
                    self.modal = Some(ActiveModal::OpenPath {
                        path,
                        needs_focus,
                        error,
                    });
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
                            ctx.copy_text(buffer.text().to_owned());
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
