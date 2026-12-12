use super::{PostermanApp, modals::ActiveModal};
use crate::{
    auth_modal::{AuthSecretHttpUpdate, AuthSecretModal},
    cards::{CardAction, CardShowContext, CardViewState, EditorViewMode},
    editor,
    explorer::{ExplorerContext, ExplorerUiAction},
    import_dialog::ImportDialog,
    pins,
    response::{ResponseAction, SplitDirection},
    theme::{self, Palette},
    toolbar::{self, ScriptVarRow, SidebarWorkspaceContext, ToolbarAction, ToolbarContext},
    variable_tooltip::{self, VariableTooltip},
};
use eframe::egui;
use posterman_core::{
    auth,
    editor::{EditorBuffer, SyntaxKind},
    env, parser,
    script::discover,
    state::StateStore,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

impl PostermanApp {
    pub(super) fn show_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        modal_open: bool,
        buffer_dirty: bool,
        p: &Palette,
    ) {
        let session_count =
            self.workspace.cached_responses().len() + self.workspace.script_vars().len();
        let session_open =
            session_count > 0 && egui::Popup::is_id_open(ctx, toolbar::session_popup_id());
        let cached_entries: Vec<(PathBuf, String, u16)> = if session_open {
            self.workspace
                .cached_responses()
                .iter()
                .map(|(path, id, response)| (path.to_path_buf(), id.to_owned(), response.status))
                .collect()
        } else {
            Vec::new()
        };
        let script_vars: Vec<ScriptVarRow> =
            if session_open && !self.workspace.script_vars().is_empty() {
                let open_file_vars = self
                    .workspace
                    .buffer()
                    .filter(|buffer| buffer.syntax_kind() == SyntaxKind::Http)
                    .map(|buffer| env::file_variable_names_lossy(buffer.text()))
                    .unwrap_or_default();
                self.workspace
                    .script_vars()
                    .iter()
                    .map(|(name, value)| ScriptVarRow {
                        name: name.to_owned(),
                        value: value.to_owned(),
                        is_secret: env::is_secret_name(name),
                        shadowed_by_file_var: open_file_vars.contains(name),
                    })
                    .collect()
            } else {
                Vec::new()
            };
        let env_label = self.workspace.environment_label();
        let env_open = egui::Popup::is_id_open(ctx, toolbar::env_popup_id(self.workspace.root()));
        let env_local_summary = if env_open {
            self.workspace
                .root()
                .and_then(|root| auth::summarize_env_local(root).ok())
        } else {
            None
        };
        let mut toolbar_action = None;
        egui::Panel::top("toolbar")
            .frame(theme::toolbar_frame(p))
            .show(ui, |ui| {
                if modal_open {
                    ui.disable();
                }
                let toolbar_ctx = ToolbarContext {
                    workspace_root: self.workspace.root(),
                    environments: self.workspace.environments(),
                    selected_environment: self.workspace.selected_environment(),
                    environment_label: &env_label,
                    env_local_summary,
                    has_buffer: self.workspace.buffer().is_some(),
                    buffer_dirty,
                    folder_picker_busy: self.folder_picker.is_some(),
                    session_count,
                    cached_entries: &cached_entries,
                    script_vars: &script_vars,
                    scripts_enabled: self.scripts_enabled,
                    sidebar_open: self.sidebar_open,
                    dark: self.dark,
                    split: self.split,
                };
                toolbar_action = toolbar::show(ui, &toolbar_ctx);
            });
        if let Some(action) = toolbar_action {
            self.handle_toolbar_action(ctx, action);
        }
    }

    fn handle_toolbar_action(&mut self, ctx: &egui::Context, action: ToolbarAction) {
        match action {
            ToolbarAction::OpenFolder => self.pick_folder(ctx),
            ToolbarAction::OpenPath => {
                let initial = self
                    .workspace
                    .root()
                    .map(|path| theme::format_workspace_path(path).display_path)
                    .unwrap_or_default();
                self.modal = Some(ActiveModal::OpenPath {
                    path: initial,
                    needs_focus: true,
                    error: None,
                });
            }
            ToolbarAction::Save => self.save(),
            ToolbarAction::ToggleFinder => self.toggle_finder(),
            ToolbarAction::Import => {
                self.reconcile_active_buffer();
                self.modal = Some(ActiveModal::Import(Box::new(ImportDialog::new())));
            }
            ToolbarAction::ToggleSidebar => {
                self.sidebar_open = !self.sidebar_open;
                self.persist_ui_preferences();
            }
            ToolbarAction::SetTheme(dark) => {
                if self.dark != dark {
                    self.dark = dark;
                    self.apply_theme(ctx);
                    self.persist_ui_preferences();
                }
            }
            ToolbarAction::OpenFonts => {
                self.modal = Some(ActiveModal::Fonts(Box::new(
                    crate::fonts_dialog::FontsDialog::new(self.font_warning.clone()),
                )));
            }
            ToolbarAction::ToggleScripts => {
                self.scripts_enabled = !self.scripts_enabled;
                self.status = if self.scripts_enabled {
                    "Scripts enabled".into()
                } else {
                    "Scripts disabled · sidecar files will be skipped".into()
                };
                ctx.request_repaint();
            }
            ToolbarAction::RevokeScriptTrust => {
                if let Some(root) = self.workspace.root().map(Path::to_path_buf)
                    && self.state.revoke_workspace_trust(&root)
                {
                    self.flush_state();
                    self.status = "Revoked script trust for this workspace".into();
                    ctx.request_repaint();
                }
            }
            ToolbarAction::SetSplit(split) => {
                self.split = split;
                self.persist_ui_preferences();
                ctx.request_repaint();
            }
            ToolbarAction::SelectEnvironment(selected_environment) => {
                self.reconcile_active_buffer();
                let had_session = !self.workspace.cached_responses().is_empty()
                    || !self.workspace.script_vars().is_empty();
                let session_gen_before = self.workspace.session_generation();
                let result = self.workspace.set_environment(selected_environment);
                if result.is_ok() && self.workspace.session_generation() != session_gen_before {
                    self.session.reset_for_session_change(false);
                }
                self.report(
                    result,
                    if had_session {
                        "Environment selected · buffer saved · session state cleared"
                    } else {
                        "Environment selected · buffer saved"
                    },
                );
            }
            ToolbarAction::OpenAddSecret => {
                if let Some(root) = self.workspace.root() {
                    self.modal = Some(ActiveModal::AuthSecret(Box::new(
                        AuthSecretModal::new_blank(root),
                    )));
                }
            }
            ToolbarAction::RemoveCached(path, id) => {
                self.workspace.remove_cached_response(&path, &id);
                self.status = format!("Removed cached @{id}");
                ctx.request_repaint();
            }
            ToolbarAction::RemoveScriptVar(name) => {
                self.workspace.remove_script_var(&name);
                self.status = format!("Removed script variable {name}");
                ctx.request_repaint();
            }
            ToolbarAction::ClearAllSession => {
                self.workspace.clear_session_state();
                self.status = "Session variables and cached responses cleared".into();
                ctx.request_repaint();
            }
            ToolbarAction::CopyWorkspacePath(root) => {
                let display_path = theme::format_workspace_path(&root).display_path;
                ctx.copy_text(display_path);
                self.error = None;
                self.status = "Workspace path copied".into();
            }
        }
    }

    pub(super) fn show_status_bar(&mut self, ui: &mut egui::Ui, buffer_dirty: bool, p: &Palette) {
        egui::Panel::bottom("status")
            .frame(theme::status_frame(p))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if let Some(error) = &self.error {
                        theme::status_dot(ui, p.danger);
                        ui.add(
                            egui::Label::new(egui::RichText::new(error.as_str()).color(p.danger))
                                .truncate(),
                        )
                        .on_hover_text(error);
                        if ui.small_button("Dismiss").clicked() {
                            self.error = None;
                        }
                    } else if self.folder_picker.is_some() {
                        ui.spinner();
                        ui.label(egui::RichText::new("Choose a workspace folder…").color(p.weak));
                    } else {
                        theme::status_dot(
                            ui,
                            if self.session.is_sending() {
                                p.accent
                            } else {
                                p.success
                            },
                        );
                        ui.label(&self.status);
                        if buffer_dirty {
                            theme::pill(
                                ui,
                                "Modified · saves on switch or close",
                                p.warning,
                                p.pill_bg(p.warning),
                            );
                        }
                    }
                    let mut cancel_clicked = false;
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.session.is_sending() {
                            if ui.small_button("Cancel").clicked() {
                                cancel_clicked = true;
                            }
                            theme::pill(ui, "Sending", p.accent, p.tint(p.accent, 40));
                        }
                    });
                    if cancel_clicked {
                        self.cancel_in_flight();
                    }
                });
            });
    }

    pub(super) fn show_sidebar(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        modal_open: bool,
        buffer_dirty: bool,
        p: &Palette,
    ) {
        let active_pin = self.active_pinned_target();
        let workspace_trusted = self
            .workspace
            .root()
            .is_some_and(|root| self.state.is_workspace_trusted(root));
        let mut workspace_action = None;
        let mut pin_action = None;
        let mut explorer_ui_action = None;
        if self.sidebar_open {
            egui::Panel::left("explorer")
                .default_size(248.0)
                .min_size(170.0)
                .max_size(480.0)
                .frame(theme::panel_frame(p))
                .show(ui, |ui| {
                    if modal_open {
                        ui.disable();
                    }
                    let ws_ctx = SidebarWorkspaceContext {
                        workspace_root: self.workspace.root(),
                        folder_picker_busy: self.folder_picker.is_some(),
                        workspace_trusted,
                    };
                    if let Some(action) = toolbar::show_sidebar_workspace(ui, &ws_ctx) {
                        workspace_action = Some(action);
                    }
                    ui.add_space(6.0);
                    theme::hairline(ui, p);
                    ui.add_space(6.0);
                    if let Some(action) = pins::show(
                        ui,
                        self.state.pins(),
                        active_pin
                            .as_ref()
                            .map(|(path, idx)| (path.as_path(), *idx)),
                    ) {
                        pin_action = Some(action);
                    }
                    let explorer_ctx = ExplorerContext {
                        has_workspace: self.workspace.root().is_some(),
                        entries: self.workspace.tree(),
                        tree_revision: self.workspace.tree_revision(),
                        selected: self.workspace.buffer().map(EditorBuffer::path),
                        selected_dirty: buffer_dirty,
                        selected_env: self.workspace.selected_environment(),
                    };
                    if let Some(action) =
                        crate::explorer::show_panel(ui, &mut self.explorer_ui, &explorer_ctx)
                    {
                        explorer_ui_action = Some(action);
                    }
                });
        }
        if let Some(action) = workspace_action {
            self.handle_toolbar_action(ctx, action);
            ctx.request_repaint();
        }
        if let Some(action) = pin_action {
            self.handle_pin_sidebar_action(action);
            ctx.request_repaint();
        }
        if let Some(action) = explorer_ui_action {
            match action {
                ExplorerUiAction::Core(core_action) => self.explorer_action(core_action),
                ExplorerUiAction::Refresh => {
                    let result = self.workspace.refresh();
                    self.report(result, "Explorer refreshed");
                }
                ExplorerUiAction::OpenWorkspace => self.pick_folder(ctx),
            }
        }
    }

    pub(super) fn show_response_panel(&mut self, ui: &mut egui::Ui, modal_open: bool, p: &Palette) {
        let split_before = self.split;
        let mut response_action = None;
        match self.split {
            SplitDirection::Horizontal => {
                let max_height = (ui.available_height() - 120.0).max(100.0);
                egui::Panel::bottom("response")
                    .resizable(true)
                    .default_size(260.0)
                    .min_size(100.0)
                    .max_size(max_height)
                    .frame(theme::panel_frame(p))
                    .show(ui, |ui| {
                        if modal_open {
                            ui.disable();
                        }
                        ui.set_min_height(ui.available_height());
                        response_action = self.session.response.show(ui, &mut self.split);
                    });
            }
            SplitDirection::Vertical => {
                let max_width = (ui.available_width() - 180.0).max(220.0);
                egui::Panel::right("response_right")
                    .resizable(true)
                    .default_size(460.0)
                    .min_size(220.0)
                    .max_size(max_width)
                    .frame(theme::panel_frame(p))
                    .show(ui, |ui| {
                        if modal_open {
                            ui.disable();
                        }
                        ui.set_min_size(ui.available_size());
                        response_action = self.session.response.show(ui, &mut self.split);
                    });
            }
        }
        if self.split != split_before {
            self.persist_ui_preferences();
        }
        match response_action {
            Some(ResponseAction::Cancel) => {
                self.cancel_in_flight();
                ui.ctx().request_repaint();
            }
            Some(ResponseAction::JumpToScript(loc)) => {
                self.jump_to_script_location(loc);
                ui.ctx().request_repaint();
            }
            Some(ResponseAction::SaveTokenToEnvLocal {
                suggested_var,
                token,
            }) => {
                if let Some(root) = self.workspace.root() {
                    self.modal = Some(ActiveModal::AuthSecret(Box::new(
                        AuthSecretModal::for_variable(root, suggested_var, token),
                    )));
                }
            }
            Some(ResponseAction::CopyTokenRef) => {
                if let Some(request_id) = self.session.response.cached_as.clone() {
                    let posix_file = self
                        .session
                        .response_identity
                        .as_ref()
                        .map(|id| posterman_core::fs_safe::format_posix_path(&id.key.path));
                    let expr = match posix_file {
                        Some(path) => {
                            format!("{{{{{path}#{request_id}.response.body.access_token}}}}")
                        }
                        None => format!("{{{{{request_id}.response.body.access_token}}}}"),
                    };
                    ui.ctx().copy_text(expr.clone());
                    self.error = None;
                    self.status = format!("Copied {expr}");
                }
            }
            None => {}
        }
    }

    pub(super) fn show_editor_panel(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        modal_open: bool,
        p: &Palette,
    ) -> Option<usize> {
        let root = self.workspace.root().map(Path::to_path_buf);
        let selected_env = self.workspace.selected_environment().map(Path::to_path_buf);
        let (known_vars, known_rev) = self.caches.cached_known_variables(&self.workspace);
        let mut prepared_variables = self.caches.prepare_variables(&self.workspace);
        let (has_sidecar, paired_http) = self.caches.sidecar_status(&self.workspace);
        let cached_keys = self.workspace.cached_responses().keys_arc();
        let responses_rev = self.workspace.cached_responses().revision();
        let env_names_error = self.workspace.env_names_error().map(str::to_owned);
        let mut cursor_index = self.workspace.cursor_index();
        let any_sending = self.session.is_sending();
        let sending_block_ref = self.session.sending_block.clone();
        let mut card_send_index: Option<usize> = None;
        let mut header_action: Option<EditorHeaderAction> = None;
        let mut pin_toggled: Option<bool> = None;
        let mut pin_renamed = false;
        let mut mode_changed = false;
        let workspace_trusted = root
            .as_deref()
            .is_some_and(|r| self.state.is_workspace_trusted(r));
        let paired_rerun_label = paired_http.as_ref().map(|http_path| {
            self.session
                .last_http_block
                .get(http_path)
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| {
                    http_path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                })
        });
        let cached_doc = if self.cards.mode == EditorViewMode::Cards {
            self.ensure_reconciled_document()
        } else {
            None
        };
        let buffer_dirty = self
            .workspace
            .buffer()
            .is_some_and(EditorBuffer::is_dirty_cached);
        let variable_inspector = prepared_variables.as_ref().map(|(_, lazy)| lazy);

        egui::CentralPanel::default()
            .frame(theme::editor_frame(p))
            .show(ui, |ui| {
                if modal_open {
                    ui.disable();
                }
                if let Some(buffer) = self.workspace.buffer_mut() {
                    let is_http = buffer.syntax_kind() == SyntaxKind::Http;
                    let is_active_env = selected_env.as_deref() == Some(buffer.path());
                    let header_out = show_editor_header(
                        ui,
                        EditorHeaderCtx {
                            is_http,
                            is_active_env,
                            buffer_dirty,
                            cursor_index,
                            cached_doc: cached_doc.as_deref(),
                            scripts_enabled: self.scripts_enabled,
                            workspace_trusted,
                            has_sidecar,
                            paired_http: paired_http.as_deref(),
                            paired_rerun_label: paired_rerun_label.as_deref(),
                            any_sending,
                        },
                        buffer,
                        &mut self.cards,
                        &mut self.state,
                        p,
                    );
                    header_action = header_out.action;
                    mode_changed = header_out.mode_changed;
                    pin_renamed = header_out.pin_renamed;
                    if let Some(error) = &env_names_error {
                        ui.colored_label(p.danger, error);
                    }
                    ui.add_space(2.0);
                    theme::hairline(ui, p);
                    ui.add_space(4.0);
                    if is_http && self.cards.mode == EditorViewMode::Cards {
                        let doc = cached_doc
                            .unwrap_or_else(|| Arc::new(parser::parse_document(buffer.text())));
                        let pinned_blocks = self.state.pinned_indices_for_file(buffer.path());
                        let sending_block = sending_block_ref
                            .as_ref()
                            .filter(|(path, _)| path.as_path() == buffer.path())
                            .map(|(_, idx)| *idx);
                        let card_output = self.cards.show(
                            ui,
                            CardShowContext {
                                root: root.as_deref(),
                                buffer,
                                doc: &doc,
                                raw_cache: &mut self.highlight,
                                known: known_vars.as_deref(),
                                known_rev,
                                variables: variable_inspector,
                                cached_responses: &cached_keys,
                                responses_rev,
                                cursor_index: &mut cursor_index,
                                focus_editor: &mut self.focus_editor,
                                any_sending,
                                sending_block,
                                pinned_blocks: &pinned_blocks,
                            },
                        );
                        if let Some(inserted) = card_output.blocks_inserted {
                            match inserted.after_index {
                                Some(idx) => self.state.on_blocks_inserted(
                                    buffer.path(),
                                    idx,
                                    inserted.delta,
                                ),
                                None => self
                                    .state
                                    .on_blocks_prepended(buffer.path(), inserted.delta),
                            }
                        }
                        if let Some(index) = card_output.renamed_block {
                            let updated_doc = parser::parse_document(buffer.text());
                            if let Some(block) = updated_doc.blocks.get(index)
                                && self.state.on_block_renamed(buffer.path(), index, block)
                            {
                                pin_renamed = true;
                            }
                        }
                        match card_output.action {
                            Some(CardAction::Send(index)) => {
                                card_send_index = Some(index);
                            }
                            Some(CardAction::TogglePin(index)) => {
                                if let Some(block) = doc.blocks.get(index) {
                                    let pinned = self.state.toggle(buffer.path(), index, block);
                                    pin_toggled = Some(pinned);
                                }
                            }
                            Some(CardAction::OpenAuthSecret(req)) => {
                                if let Some(ws_root) = root.as_deref() {
                                    let http_update =
                                        req.replace_in_http.map(|(file_path, block_index)| {
                                            AuthSecretHttpUpdate::ReplaceCardSecret {
                                                file_path,
                                                block_index,
                                                auth_config: req.auth_config.clone(),
                                                slot: req.slot,
                                            }
                                        });
                                    self.modal = Some(ActiveModal::AuthSecret(Box::new(
                                        AuthSecretModal::for_variable(
                                            ws_root,
                                            req.var_name,
                                            req.secret_value,
                                        )
                                        .with_http_update(
                                            req.auth_config,
                                            req.slot,
                                            http_update,
                                        ),
                                    )));
                                }
                            }
                            None => {}
                        }
                    } else {
                        egui::ScrollArea::both()
                            .id_salt((&root, buffer.path()))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let id = egui::Id::unique((&root, buffer.path()));
                                let raw_jump = self
                                    .pending_raw_jump
                                    .as_ref()
                                    .filter(|jump| jump.path.as_path() == buffer.path())
                                    .map(|jump| (jump.char_index, jump.line));
                                if let Some((jump_char, _)) = raw_jump {
                                    let mut state =
                                        egui::text_edit::TextEditState::load(ui.ctx(), id)
                                            .unwrap_or_default();
                                    let ccursor = egui::text::CCursor::new(jump_char);
                                    state.cursor.set_char_range(Some(
                                        egui::text::CCursorRange::one(ccursor),
                                    ));
                                    state.store(ui.ctx(), id);
                                }
                                let output = editor::show(
                                    ui,
                                    buffer,
                                    &mut self.highlight,
                                    id,
                                    editor::EditorHighlightContext {
                                        known: known_vars.as_deref(),
                                        known_rev: Some(known_rev),
                                        cached_responses: Some(&cached_keys),
                                        responses_rev: Some(responses_rev),
                                    },
                                );
                                if let Some(variables) = variable_inspector {
                                    variable_tooltip::show(
                                        ui,
                                        &output,
                                        &self.highlight,
                                        buffer.text(),
                                        VariableTooltip {
                                            variables,
                                            file_source: buffer.text(),
                                            current_file: buffer.path(),
                                            cached_responses: &cached_keys,
                                        },
                                    );
                                }
                                if let Some((jump_char, jump_line)) = raw_jump {
                                    output.response.request_focus();
                                    cursor_index = jump_char;
                                    if let Some(row) = output.galley.rows.get(jump_line) {
                                        let row_rect =
                                            row.rect().translate(output.galley_pos.to_vec2());
                                        ui.scroll_to_rect(row_rect, Some(egui::Align::Center));
                                    }
                                    self.pending_raw_jump = None;
                                    self.focus_editor = false;
                                } else {
                                    if let Some(range) = output.cursor_range {
                                        cursor_index = range.primary.index.0;
                                    }
                                    if self.focus_editor {
                                        output.response.request_focus();
                                        self.focus_editor = false;
                                    }
                                }
                            });
                    }
                } else {
                    show_welcome_state(ui, p);
                }
            });

        if let Some((key, lazy)) = prepared_variables.take() {
            self.caches.finish_variables(key, lazy);
        }
        self.workspace.set_cursor_index(cursor_index);
        if mode_changed {
            self.persist_ui_preferences();
        }
        if let Some(pinned) = pin_toggled {
            self.status = if pinned {
                "Request pinned"
            } else {
                "Request unpinned"
            }
            .into();
            self.flush_state();
            ctx.request_repaint();
        } else if pin_renamed {
            self.flush_state();
            ctx.request_repaint();
        }

        match header_action {
            Some(EditorHeaderAction::OpenFile(path)) => {
                let res = self.open_file(&path);
                self.report(res, "File opened · previous buffer saved");
                ctx.request_repaint();
            }
            Some(EditorHeaderAction::CreateSidecar(http_path)) => {
                let preserved_identity = self.session.response_identity.clone();
                self.reconcile_active_buffer();
                match self.workspace.create_sidecar_for_http(&http_path) {
                    Ok((sidecar, warning)) => {
                        self.cards.on_file_opened(&sidecar);
                        self.pending_raw_jump = None;
                        self.focus_editor = true;
                        self.session.response_identity = preserved_identity;
                        self.status = format!("Created {}", sidecar.display());
                        self.error = warning;
                        self.flush_state();
                    }
                    Err(error) => self.error = Some(format!("{error:#}")),
                }
                ctx.request_repaint();
            }
            Some(EditorHeaderAction::SendCurrent) => {
                self.start_request(ctx, None);
            }
            None => {}
        }

        card_send_index
    }
}

enum EditorHeaderAction {
    OpenFile(PathBuf),
    CreateSidecar(PathBuf),
    SendCurrent,
}

struct EditorHeaderCtx<'a> {
    is_http: bool,
    is_active_env: bool,
    buffer_dirty: bool,
    cursor_index: usize,
    cached_doc: Option<&'a parser::Document>,
    scripts_enabled: bool,
    workspace_trusted: bool,
    has_sidecar: bool,
    paired_http: Option<&'a Path>,
    paired_rerun_label: Option<&'a str>,
    any_sending: bool,
}

#[derive(Default)]
struct EditorHeaderOutput {
    action: Option<EditorHeaderAction>,
    mode_changed: bool,
    pin_renamed: bool,
}

fn show_editor_header(
    ui: &mut egui::Ui,
    ctx: EditorHeaderCtx<'_>,
    buffer: &mut EditorBuffer,
    cards: &mut CardViewState,
    state: &mut StateStore,
    p: &Palette,
) -> EditorHeaderOutput {
    let EditorHeaderCtx {
        is_http,
        is_active_env,
        buffer_dirty,
        cursor_index,
        cached_doc,
        scripts_enabled,
        workspace_trusted,
        has_sidecar,
        paired_http,
        paired_rerun_label,
        any_sending,
    } = ctx;
    let mut out = EditorHeaderOutput::default();
    let mode_changed = &mut out.mode_changed;
    let pin_renamed = &mut out.pin_renamed;
    let mut header_action = None;
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if is_http {
                let prev_mode = cards.mode;
                let (cards_resp, raw_resp) = theme::segmented_toggle(
                    ui,
                    (
                        crate::icons::LAYOUT_LIST,
                        "Cards",
                        cards.mode == EditorViewMode::Cards,
                    ),
                    (crate::icons::CODE, "Raw", cards.mode == EditorViewMode::Raw),
                    p,
                );
                let cards_clicked = cards_resp
                    .on_hover_text("Show collapsible per-request cards")
                    .clicked();
                let raw_clicked = raw_resp
                    .on_hover_text("Edit full .http file as plain text")
                    .clicked();
                if cards_clicked {
                    cards.mode = EditorViewMode::Cards;
                    cards.exit_raw_fallback(buffer.path());
                } else if raw_clicked {
                    cards.mode = EditorViewMode::Raw;
                }
                if (raw_clicked || cards_clicked) && cards.mode != prev_mode {
                    *mode_changed = true;
                    if cards.mode == EditorViewMode::Raw
                        && let Some(index) = buffer.edit_text_if_changed(|path, text| {
                            let renamed = cards.commit_active_rename(path, text);
                            let changed = renamed.is_some();
                            (renamed, changed)
                        })
                    {
                        let updated_doc = parser::parse_document(buffer.text());
                        if let Some(block) = updated_doc.blocks.get(index)
                            && state.on_block_renamed(buffer.path(), index, block)
                        {
                            *pin_renamed = true;
                        }
                    }
                    ui.ctx().request_repaint();
                }
                let showing_raw =
                    cards.mode == EditorViewMode::Raw || cards.is_raw_fallback(buffer.path());
                if showing_raw {
                    ui.add_space(4.0);
                    if theme::accent_labeled_icon_button(
                        ui,
                        crate::icons::SEND,
                        "Send",
                        !any_sending,
                        p,
                    )
                    .on_hover_text(format!(
                        "Send request under cursor · {} · saves first",
                        theme::shortcut_label("Enter")
                    ))
                    .clicked()
                    {
                        header_action = Some(EditorHeaderAction::SendCurrent);
                    }
                }
                ui.add_space(4.0);
                let summary = cached_doc.and_then(|doc| cards.header_summary(buffer.path(), doc));
                if let Some(summary) = summary {
                    ui.label(egui::RichText::new(summary).small().color(p.weak));
                } else {
                    ui.label(
                        egui::RichText::new(format!(
                            "line {}",
                            parser::cursor_line(buffer.text(), cursor_index) + 1
                        ))
                        .small()
                        .color(p.weak),
                    );
                }
            } else {
                if let Some(rerun_name) = paired_rerun_label {
                    let label = format!("Re-run {rerun_name}");
                    if theme::accent_labeled_icon_button(
                        ui,
                        crate::icons::SEND,
                        &label,
                        !any_sending,
                        p,
                    )
                    .on_hover_text(format!(
                        "Save script & re-run request ({})",
                        theme::shortcut_label("Enter")
                    ))
                    .clicked()
                    {
                        header_action = Some(EditorHeaderAction::SendCurrent);
                    }
                    ui.add_space(4.0);
                }
                ui.label(
                    egui::RichText::new(format!(
                        "line {}",
                        parser::cursor_line(buffer.text(), cursor_index) + 1
                    ))
                    .small()
                    .color(p.weak),
                );
            }

            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let (file_glyph, file_color) = theme::file_icon(buffer.path(), is_active_env, p);
                ui.label(
                    crate::icons::rich(ui.ctx(), file_glyph)
                        .size(14.0)
                        .color(file_color),
                );
                let full_display = buffer.path().display().to_string();
                let mut path_job = egui::text::LayoutJob::default();
                let body_font = egui::TextStyle::Body.resolve(ui.style());
                if let Some(parent) = buffer
                    .path()
                    .parent()
                    .filter(|parent| !parent.as_os_str().is_empty())
                    && let Some(file_name) = buffer.path().file_name()
                {
                    path_job.append(
                        &format!("{}/", parent.display()),
                        0.0,
                        egui::TextFormat::simple(body_font.clone(), p.weak),
                    );
                    path_job.append(
                        &file_name.to_string_lossy(),
                        0.0,
                        egui::TextFormat::simple(body_font, p.text),
                    );
                } else {
                    path_job.append(
                        &full_display,
                        0.0,
                        egui::TextFormat::simple(body_font, p.text),
                    );
                }
                ui.add(egui::Label::new(path_job).truncate())
                    .on_hover_text(&full_display);
                if buffer_dirty {
                    theme::pill(ui, "Modified", p.warning, p.pill_bg(p.warning))
                        .on_hover_text("Saves when switching files or closing the window");
                }
                // 1-click `.http` <-> `.http.js` sidecar switch pill (cached per tree_revision),
                // or `+ Script` to create a starter sidecar pre-populated with `# @name` ids.
                if is_http {
                    if has_sidecar {
                        let sidecar = discover::sidecar_path(buffer.path());
                        let pill_name = sidecar
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned();
                        let (fg, tip) = if !scripts_enabled {
                            (
                                p.weak,
                                format!("Open {pill_name} (scripts currently disabled)"),
                            )
                        } else if workspace_trusted {
                            (p.accent, format!("Open paired script {pill_name}"))
                        } else {
                            (
                                p.warning,
                                format!("Open paired script {pill_name} (not yet trusted)"),
                            )
                        };
                        if theme::clickable_pill(ui, &pill_name, fg, p.pill_bg(fg))
                            .on_hover_text(tip)
                            .clicked()
                        {
                            header_action = Some(EditorHeaderAction::OpenFile(sidecar));
                        }
                    } else if theme::clickable_pill(ui, "+ Script", p.weak, p.surface_hover())
                        .on_hover_text(format!(
                            "Create paired script {}",
                            discover::sidecar_path(buffer.path()).display()
                        ))
                        .clicked()
                    {
                        header_action = Some(EditorHeaderAction::CreateSidecar(
                            buffer.path().to_path_buf(),
                        ));
                    }
                } else if let Some(http_path) = paired_http {
                    let http_name = http_path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    let pill_label = format!("← {http_name}");
                    if theme::clickable_pill(ui, &pill_label, p.accent, p.pill_bg(p.accent))
                        .on_hover_text(format!("Switch back to {}", http_path.display()))
                        .clicked()
                    {
                        header_action = Some(EditorHeaderAction::OpenFile(http_path.to_path_buf()));
                    }
                }
            });
        });
    });
    out.action = header_action;
    out
}

fn show_welcome_state(ui: &mut egui::Ui, p: &Palette) {
    ui.vertical_centered(|ui| {
        ui.add_space(ui.available_height() * 0.2);
        ui.label(
            crate::icons::rich(ui.ctx(), crate::icons::GLOBE)
                .size(28.0)
                .color(p.tint(p.accent, 160)),
        );
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new("One workspace. One buffer.")
                .size(21.0)
                .strong()
                .color(p.text),
        );
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new("Select a text file in the explorer to edit it.").color(p.weak),
        );
        ui.add_space(14.0);
        ui.label(
            egui::RichText::new(format!(
                "{}: open folder    {}: find file    {}: save    {}: send request",
                theme::shortcut_label("O"),
                theme::shortcut_label("P"),
                theme::shortcut_label("S"),
                theme::shortcut_label("Enter"),
            ))
            .small()
            .color(p.weak),
        );
        ui.label(
            egui::RichText::new(
                "Changes are saved when switching files, switching workspaces, or closing the window.",
            )
            .small()
            .color(p.weak),
        );
    });
}
