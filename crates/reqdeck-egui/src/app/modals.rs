use super::{ReqDeckApp, response_cache::RequestIdentity};
use crate::{
    curl_import_dialog::{CurlImportAction, CurlImportDialog, CurlImportTarget},
    file_dialog::{DialogAction, FileDialog, FileOperation},
    finder::{FinderAction, QuickFinder},
    fonts,
    fonts_dialog::FontsDialog,
    import_dialog::{ImportAction, ImportDialog},
    postman_import_dialog::{PostmanImportAction, PostmanImportDialog},
    theme,
};
use eframe::egui;
use reqdeck_core::{fs_safe::PathMutation, workspace::PreparedRequest};
use std::path::{Path, PathBuf};

pub(super) struct PendingTrustRequest {
    pub prepared: PreparedRequest,
    pub identity: Option<RequestIdentity>,
    pub origin_prefix: String,
    pub environment_label: String,
    pub block_index: Option<usize>,
    pub buffer_path: Option<PathBuf>,
}

pub(super) struct TrustScriptsModal {
    pending: PendingTrustRequest,
}

enum TrustScriptsAction {
    Trust,
    SendWithout,
    ViewScript,
    Cancel,
}

impl TrustScriptsModal {
    pub(super) fn new(pending: PendingTrustRequest) -> Self {
        Self { pending }
    }

    fn show(&self, ctx: &egui::Context) -> Option<TrustScriptsAction> {
        let mut choice = None;
        let ws_display = self.pending.prepared.workspace_root.display().to_string();
        let sidecar_display = self
            .pending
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
                        "Scripts run in a sandboxed JS runtime, but scripts are not a data boundary. They can read every variable available to this workspace, including selected env/*.env secrets, process environment variables, and cached response values, and they can modify the outgoing request's URL, headers, and body.",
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
                        choice = Some(TrustScriptsAction::Trust);
                    }
                    if ui.button("Send without scripts").clicked() {
                        choice = Some(TrustScriptsAction::SendWithout);
                    }
                    if ui.button("View script").clicked() {
                        choice = Some(TrustScriptsAction::ViewScript);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(TrustScriptsAction::Cancel);
                    }
                });
            },
        );
        if choice.is_none() && should_close {
            choice = Some(TrustScriptsAction::Cancel);
        }
        choice
    }
}

pub(super) struct OpenPathModal {
    path: String,
    needs_focus: bool,
    error: Option<String>,
}

enum OpenPathAction {
    Open(PathBuf),
    Cancel,
}

impl OpenPathModal {
    pub(super) fn new(initial: String) -> Self {
        Self {
            path: initial,
            needs_focus: true,
            error: None,
        }
    }

    fn set_error(&mut self, error: String) {
        self.error = Some(error);
        self.needs_focus = true;
    }

    fn show(&mut self, ctx: &egui::Context) -> Option<OpenPathAction> {
        let mut open = false;
        let mut cancel = false;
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
                    egui::TextEdit::singleline(&mut self.path)
                        .id_salt("open_workspace_path_input")
                        .desired_width(f32::INFINITY),
                );
                if self.needs_focus {
                    response.request_focus();
                    self.needs_focus = false;
                }
                if response.changed() {
                    self.error = None;
                }
                open =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if let Some(err) = &self.error {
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
        if should_close || cancel {
            Some(OpenPathAction::Cancel)
        } else if open {
            Some(OpenPathAction::Open(PathBuf::from(self.path.as_str())))
        } else {
            None
        }
    }
}

pub(super) struct CloseFailedModal;

#[derive(Default)]
struct CloseFailedOutcome {
    copy_buffer: bool,
    keep_editing: bool,
    discard_and_close: bool,
}

impl CloseFailedModal {
    fn show(&self, ctx: &egui::Context) -> CloseFailedOutcome {
        let mut outcome = CloseFailedOutcome::default();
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
                        "Your edits are still open here. Keep editing to recover them,",
                    )
                    .color(p.text),
                );
                ui.label(
                    egui::RichText::new("or explicitly discard them to close ReqDeck.")
                        .color(p.text),
                );
                ui.add_space(4.0);
                if ui.button("Copy unsaved text").clicked() {
                    outcome.copy_buffer = true;
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add(theme::primary(p, "Keep editing")).clicked() {
                        outcome.keep_editing = true;
                    }
                    if ui
                        .add(theme::danger(p, "Discard edits and close"))
                        .clicked()
                    {
                        outcome.discard_and_close = true;
                    }
                });
            },
        );
        if should_close && !outcome.discard_and_close {
            outcome.keep_editing = true;
        }
        outcome
    }
}

pub(super) enum ActiveModal {
    Finder(Box<QuickFinder>),
    FileDialog(FileDialog),
    Import(Box<ImportDialog>),
    PostmanImport(Box<PostmanImportDialog>),
    CurlImport(Box<CurlImportDialog>),
    Fonts(Box<FontsDialog>),
    TrustScripts(Box<TrustScriptsModal>),
    OpenPath(OpenPathModal),
    CloseFailed(CloseFailedModal),
}

impl ReqDeckApp {
    fn apply_path_mutation(&mut self, mutation: PathMutation<'_>) {
        self.completion_popup.close();
        self.caches.invalidate_paired_http_meta();
        self.cards.apply_path_mutation(mutation);
        self.state.apply_path_mutation(mutation);
        self.explorer_ui.apply_path_mutation(mutation);
        self.session.apply_path_mutation(mutation);
        let mut updated_editors = std::collections::HashMap::with_capacity(self.code_editors.len());
        for (path, state) in self.code_editors.drain() {
            if mutation.matches_deleted(&path) {
                continue;
            }
            let next_path = mutation.rewrite(&path).unwrap_or(path);
            updated_editors.insert(next_path, state);
        }
        self.code_editors = updated_editors;
        self.code_editor_lru.retain_mut(|path| {
            if mutation.matches_deleted(path) {
                return false;
            }
            if let Some(next) = mutation.rewrite(path) {
                *path = next;
            }
            true
        });
        if self
            .last_recorded_request
            .as_ref()
            .is_some_and(|(path, ..)| mutation.affects(path))
        {
            self.last_recorded_request = None;
        }
        if let Some(jump) = &mut self.pending_raw_jump {
            if mutation.matches_deleted(&jump.path) {
                self.pending_raw_jump = None;
            } else if let Some(next) = mutation.rewrite(&jump.path) {
                jump.path = next;
            }
        }
    }

    pub(super) fn sync_file_operation_state(&mut self, op: &FileOperation, dest: &Path) {
        match op {
            FileOperation::Create => self.on_active_file_changed(dest, true),
            FileOperation::CreateDir => {}
            FileOperation::Rename(ticket) => self.apply_path_mutation(PathMutation::FileRenamed {
                old: &ticket.path,
                new: dest,
            }),
            FileOperation::RenameDir(ticket) => {
                self.apply_path_mutation(PathMutation::DirRenamed {
                    old: &ticket.path,
                    new: dest,
                })
            }
            FileOperation::Delete(ticket) => {
                self.apply_path_mutation(PathMutation::FileDeleted(&ticket.path))
            }
            FileOperation::DeleteDir(ticket) => {
                self.apply_path_mutation(PathMutation::DirDeleted(&ticket.path))
            }
        }
    }

    pub(super) fn show_active_modal(&mut self, ctx: &egui::Context) {
        let Some(modal) = self.modal.take() else {
            return;
        };
        match modal {
            ActiveModal::Finder(finder) => self.handle_finder_modal(ctx, finder),
            ActiveModal::FileDialog(dialog) => self.handle_file_dialog_modal(ctx, dialog),
            ActiveModal::Import(dialog) => self.handle_import_modal(ctx, dialog),
            ActiveModal::PostmanImport(dialog) => self.handle_postman_import_modal(ctx, dialog),
            ActiveModal::CurlImport(dialog) => self.handle_curl_import_modal(ctx, dialog),
            ActiveModal::Fonts(dialog) => self.handle_fonts_modal(ctx, dialog),
            ActiveModal::TrustScripts(modal) => self.handle_trust_scripts_modal(ctx, modal),
            ActiveModal::OpenPath(modal) => self.handle_open_path_modal(ctx, modal),
            ActiveModal::CloseFailed(modal) => self.handle_close_failed_modal(ctx, modal),
        }
    }

    fn handle_finder_modal(&mut self, ctx: &egui::Context, mut finder: Box<QuickFinder>) {
        match finder.show(ctx) {
            Some(FinderAction::OpenFile(path)) => match self.open_file(&path) {
                Ok(()) => self.report(Ok(()), "File opened · previous buffer saved"),
                Err(error) => {
                    finder.error = Some(format!("{error:#}"));
                    self.modal = Some(ActiveModal::Finder(finder));
                }
            },
            Some(FinderAction::OpenRequest(target)) => match self.jump_to_request(&target) {
                Ok(()) => self.flush_state(),
                Err(error) => {
                    finder.error = Some(format!("{error:#}"));
                    self.modal = Some(ActiveModal::Finder(finder));
                }
            },
            Some(FinderAction::Cancel) => self.focus_editor = true,
            None => self.modal = Some(ActiveModal::Finder(finder)),
        }
    }

    fn handle_file_dialog_modal(&mut self, ctx: &egui::Context, mut dialog: FileDialog) {
        match dialog.show(ctx) {
            Some(DialogAction::Apply(path)) => {
                let session_gen_before = self.workspace.session_generation();
                let env_before = self.workspace.selected_environment().map(Path::to_path_buf);
                let (result, message) = match &dialog.operation {
                    FileOperation::Create => (self.workspace.create_file(&path), "File created"),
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
                        self.sync_session_after_workspace_change(
                            session_gen_before,
                            env_before.as_deref(),
                        );
                        self.flush_state();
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
        }
    }

    fn handle_import_modal(&mut self, ctx: &egui::Context, mut dialog: Box<ImportDialog>) {
        match dialog.show(ctx, &self.workspace) {
            Some(ImportAction::Import(plan)) => {
                let target_folder = dialog.target_folder.trim().to_owned();
                let session_gen_before = self.workspace.session_generation();
                let env_before = self.workspace.selected_environment().map(Path::to_path_buf);
                match self.workspace.import_openapi(&plan) {
                    Ok(summary) => {
                        self.sync_session_after_workspace_change(
                            session_gen_before,
                            env_before.as_deref(),
                        );
                        self.flush_state();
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
                            self.on_active_file_changed(first, true);
                        } else {
                            self.completion_popup.close();
                            self.caches.invalidate_paired_http_meta();
                            self.focus_editor = true;
                        }
                        self.error = summary.warning;
                    }
                    Err(error) => {
                        dialog.revalidate_collisions(&self.workspace);
                        dialog.error = Some(format!("{error:#}"));
                        self.modal = Some(ActiveModal::Import(dialog));
                    }
                }
            }
            Some(ImportAction::Cancel) => self.focus_editor = true,
            None => self.modal = Some(ActiveModal::Import(dialog)),
        }
    }

    fn handle_postman_import_modal(
        &mut self,
        ctx: &egui::Context,
        mut dialog: Box<PostmanImportDialog>,
    ) {
        match dialog.show(ctx, &self.workspace) {
            Some(PostmanImportAction::Import(plan)) => {
                let target_folder = dialog.target_folder.trim().to_owned();
                let session_gen_before = self.workspace.session_generation();
                let env_before = self.workspace.selected_environment().map(Path::to_path_buf);
                match self.workspace.import_postman(&plan) {
                    Ok(summary) => {
                        self.sync_session_after_workspace_change(
                            session_gen_before,
                            env_before.as_deref(),
                        );
                        self.flush_state();
                        let req_noun = if summary.request_count == 1 {
                            "request"
                        } else {
                            "requests"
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
                        let mut extras = Vec::new();
                        if summary.script_file_count > 0 {
                            let s_noun = if summary.script_file_count == 1 {
                                "script stub"
                            } else {
                                "script stubs"
                            };
                            extras.push(format!("{} {s_noun}", summary.script_file_count));
                        }
                        if let Some(env_path) = &summary.env_file {
                            extras.push(env_path.display().to_string());
                        }
                        self.status = if extras.is_empty() {
                            format!(
                                "Imported {} {req_noun} into {folder_display} ({} {file_noun})",
                                summary.request_count, summary.http_file_count
                            )
                        } else {
                            format!(
                                "Imported {} {req_noun} into {folder_display} ({} {file_noun} + {})",
                                summary.request_count,
                                summary.http_file_count,
                                extras.join(" + ")
                            )
                        };
                        if let Some(first) = &summary.first_http_file {
                            self.on_active_file_changed(first, true);
                        } else {
                            self.completion_popup.close();
                            self.caches.invalidate_paired_http_meta();
                            self.focus_editor = true;
                        }
                        self.error = summary.warning;
                    }
                    Err(error) => {
                        dialog.revalidate_collisions(&self.workspace);
                        dialog.error = Some(format!("{error:#}"));
                        self.modal = Some(ActiveModal::PostmanImport(dialog));
                    }
                }
            }
            Some(PostmanImportAction::Cancel) => self.focus_editor = true,
            None => self.modal = Some(ActiveModal::PostmanImport(dialog)),
        }
    }

    fn handle_curl_import_modal(&mut self, ctx: &egui::Context, mut dialog: Box<CurlImportDialog>) {
        match dialog.show(ctx, &self.workspace) {
            Some(CurlImportAction::Import {
                target,
                request,
                title,
            }) => match target {
                CurlImportTarget::AppendToActive => {
                    self.reconcile_active_buffer();
                    let Some(buffer) = self.workspace.buffer_mut() else {
                        dialog.error = Some("Open a .http file first".into());
                        self.modal = Some(ActiveModal::CurlImport(dialog));
                        return;
                    };
                    let path = buffer.path().to_path_buf();
                    let trimmed = title.trim();
                    let fmt = reqdeck_core::parser::HttpBlockFormat {
                        title: (!trimmed.is_empty()).then_some(trimmed),
                        ..reqdeck_core::parser::HttpBlockFormat::default()
                    };
                    let new_idx = buffer.edit_text(|text| {
                        reqdeck_core::parser::append_http_block(text, &request, &fmt)
                    });
                    let doc = reqdeck_core::parser::parse_document(buffer.text());
                    if let Some(block) = doc.blocks.get(new_idx) {
                        let char_index = buffer.text()[..block.bytes.start].chars().count();
                        self.activate_block_in_open_buffer(
                            path.clone(),
                            true,
                            char_index,
                            new_idx,
                            block,
                        );
                    }
                    self.error = None;
                    self.status = format!(
                        "Imported cURL request into {}",
                        reqdeck_core::fs_safe::format_posix_path(&path)
                    );
                    ctx.request_repaint();
                }
                CurlImportTarget::CreateFile(path) => {
                    self.reconcile_active_buffer();
                    let contents =
                        reqdeck_core::curl::format_imported_http_block(&request, &title, "\n");
                    match self
                        .workspace
                        .create_http_file_with_contents(&path, &contents)
                    {
                        Ok(warning) => {
                            self.on_active_file_changed(&path, true);
                            self.error = warning;
                            self.status = format!(
                                "Imported cURL request into {}",
                                reqdeck_core::fs_safe::format_posix_path(&path)
                            );
                            self.flush_state();
                            ctx.request_repaint();
                        }
                        Err(error) => {
                            dialog.revalidate_path(&self.workspace);
                            dialog.error = Some(format!("{error:#}"));
                            self.modal = Some(ActiveModal::CurlImport(dialog));
                        }
                    }
                }
            },
            Some(CurlImportAction::Cancel) => self.focus_editor = true,
            None => self.modal = Some(ActiveModal::CurlImport(dialog)),
        }
    }

    fn handle_fonts_modal(&mut self, ctx: &egui::Context, mut dialog: Box<FontsDialog>) {
        let catalog = fonts::poll_system_catalog(ctx);
        let outcome = dialog.show(ctx, &mut self.prefs.fonts, catalog);
        if outcome.family_changed {
            self.apply_fonts(ctx, catalog);
            if !self.pending_custom_fonts {
                dialog.warning = self.font_warning.clone();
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

    fn handle_trust_scripts_modal(
        &mut self,
        ctx: &egui::Context,
        mut modal: Box<TrustScriptsModal>,
    ) {
        match modal.show(ctx) {
            Some(TrustScriptsAction::Trust) => {
                self.state
                    .trust_workspace(&modal.pending.prepared.workspace_root);
                self.flush_state();
                self.launch_prepared_request(ctx, modal.pending);
            }
            Some(TrustScriptsAction::SendWithout) => {
                if let Some(batch) = &mut self.session.send_all {
                    batch.scripts_allowed = false;
                }
                modal.pending.prepared.script = None;
                modal.pending.prepared.script_context = None;
                self.launch_prepared_request(ctx, modal.pending);
            }
            Some(TrustScriptsAction::ViewScript) => {
                self.session.send_all = None;
                if let Some(plan) = modal.pending.prepared.script {
                    let res = self.open_file(&plan.path);
                    self.report(res, "Opened sidecar script");
                }
            }
            Some(TrustScriptsAction::Cancel) => {
                self.session.send_all = None;
                self.status = "Request cancelled · workspace scripts not trusted".into();
            }
            None => self.modal = Some(ActiveModal::TrustScripts(modal)),
        }
    }

    fn handle_open_path_modal(&mut self, ctx: &egui::Context, mut modal: OpenPathModal) {
        match modal.show(ctx) {
            Some(OpenPathAction::Open(target)) => {
                let result = if target.as_os_str().is_empty() {
                    Err(anyhow::anyhow!("Enter a workspace folder path"))
                } else {
                    self.open_workspace(&target)
                };
                match result {
                    Ok(()) => self.report(Ok(()), "Workspace opened"),
                    Err(err) => {
                        modal.set_error(format!("{err:#}"));
                        self.modal = Some(ActiveModal::OpenPath(modal));
                    }
                }
            }
            Some(OpenPathAction::Cancel) => self.focus_editor = true,
            None => self.modal = Some(ActiveModal::OpenPath(modal)),
        }
    }

    fn handle_close_failed_modal(&mut self, ctx: &egui::Context, modal: CloseFailedModal) {
        let outcome = modal.show(ctx);
        if outcome.copy_buffer {
            ctx.copy_text(self.workspace.unsaved_text());
        }
        if outcome.discard_and_close {
            self.discard_on_exit = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if outcome.keep_editing {
            self.focus_editor = true;
        } else {
            self.modal = Some(ActiveModal::CloseFailed(modal));
        }
    }
}
