use super::{
    ReqDeckApp,
    editor_caches::PairedRequestSummary,
    modals::{ActiveModal, OpenPathModal},
};
use crate::{
    cards::{BlockMutation, CardAction, CardShowContext, CardViewState, EditorViewMode},
    completion_popup::CompletionProvider,
    editor,
    editor_snippets::{self, SnippetInsertion},
    explorer::{ExplorerContext, ExplorerUiAction},
    http_snippets,
    import_dialog::ImportDialog,
    js_snippets, pins,
    postman_import_dialog::PostmanImportDialog,
    response::{ResponseAction, SplitDirection},
    theme::{self, Palette},
    toolbar::{self, ScriptVarRow, SidebarWorkspaceContext, ToolbarAction, ToolbarContext},
};
use eframe::egui;
use reqdeck_core::{
    editor::{EditorBuffer, SyntaxKind},
    env, parser,
    script::discover,
    state::UiPreferences,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

impl ReqDeckApp {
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
                self.workspace
                    .script_vars()
                    .iter()
                    .map(|(name, value)| ScriptVarRow {
                        name: name.to_owned(),
                        value: (!env::is_secret_name(name)).then(|| value.to_owned()),
                    })
                    .collect()
            } else {
                Vec::new()
            };
        let env_label = self.workspace.environment_label();
        let variables_count = if self
            .workspace
            .buffer()
            .is_some_and(|b| b.syntax_kind() == SyntaxKind::Http)
        {
            self.caches
                .cached_known_variables(&self.workspace)
                .0
                .as_deref()
                .map_or(0, std::collections::BTreeSet::len)
        } else {
            self.workspace
                .env_names()
                .map_or(0, std::collections::BTreeSet::len)
        };
        let variables_error = self.workspace.env_names_error().map(str::to_owned);
        let mut toolbar_action = None;
        let workspace = &self.workspace;
        let caches = &mut self.caches;
        let mut load_variables = || {
            caches
                .inspector_variables(workspace)
                .map(|vars| vars.inspect_all())
                .unwrap_or_default()
        };
        egui::Panel::top("toolbar")
            .frame(theme::toolbar_frame(p))
            .show(ui, |ui| {
                if modal_open {
                    ui.disable();
                }
                let toolbar_ctx = ToolbarContext {
                    workspace_root: workspace.root(),
                    environments: workspace.environments(),
                    selected_environment: workspace.selected_environment(),
                    environment_label: &env_label,
                    variables_count,
                    variables_error: variables_error.as_deref(),
                    has_buffer: workspace.buffer().is_some(),
                    buffer_dirty,
                    folder_picker_busy: self.folder_picker.is_some(),
                    session_count,
                    cached_entries: &cached_entries,
                    script_vars: &script_vars,
                    scripts_enabled: self.scripts_enabled,
                    sidebar_open: self.prefs.sidebar_open,
                    dark: self.prefs.dark,
                    split: self.prefs.split,
                };
                toolbar_action = toolbar::show(ui, &toolbar_ctx, &mut load_variables);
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
                self.modal = Some(ActiveModal::OpenPath(OpenPathModal::new(initial)));
            }
            ToolbarAction::Save => self.save(),
            ToolbarAction::ToggleFinder => self.toggle_finder(),
            ToolbarAction::Import => {
                self.reconcile_active_buffer();
                self.modal = Some(ActiveModal::Import(Box::new(ImportDialog::new())));
            }
            ToolbarAction::ImportPostman => {
                self.reconcile_active_buffer();
                self.modal = Some(ActiveModal::PostmanImport(Box::new(
                    PostmanImportDialog::new(),
                )));
            }
            ToolbarAction::ImportCurl => {
                self.open_curl_import_dialog();
            }
            ToolbarAction::ToggleSidebar => {
                self.mutate_prefs(|prefs| prefs.sidebar_open = !prefs.sidebar_open);
            }
            ToolbarAction::SetTheme(dark) => {
                if self.mutate_prefs(|prefs| prefs.dark = dark) {
                    self.apply_theme(ctx);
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
                self.mutate_prefs(|prefs| prefs.split = split);
                ctx.request_repaint();
            }
            ToolbarAction::SelectEnvironment(selected_environment) => {
                self.select_environment(selected_environment);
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
            ToolbarAction::ClearScriptVars => {
                let was_sending = self.session.is_sending();
                let session_gen_before = self.workspace.session_generation();
                self.workspace.clear_script_vars();
                let cleared = self.workspace.session_generation() != session_gen_before;
                if cleared {
                    self.session.reset_for_session_change(false);
                }
                self.status = if was_sending && cleared {
                    "Session variables cleared · in-flight request cancelled".into()
                } else {
                    "Session variables cleared".into()
                };
                ctx.request_repaint();
            }
            ToolbarAction::ClearAllSession => {
                let was_sending = self.session.is_sending();
                self.workspace.clear_session_state();
                self.session.reset_for_session_change(false);
                self.status = if was_sending {
                    "Session cleared · in-flight request cancelled".into()
                } else {
                    "Session variables and cached responses cleared".into()
                };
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
        if self.prefs.sidebar_open {
            egui::Panel::left("explorer")
                .default_size(236.0)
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
                        environments: self.workspace.environments(),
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
                ExplorerUiAction::SelectEnvironment(selected_environment) => {
                    self.select_environment(selected_environment);
                    ctx.request_repaint();
                }
            }
        }
    }

    pub(super) fn sync_last_env(&mut self) -> bool {
        let next_env = self.workspace.selected_environment().map(Path::to_path_buf);
        self.state.set_last_env(next_env)
    }

    fn select_environment(&mut self, selected_environment: Option<PathBuf>) {
        self.reconcile_active_buffer();
        let had_session = !self.workspace.cached_responses().is_empty()
            || !self.workspace.script_vars().is_empty();
        let session_gen_before = self.workspace.session_generation();
        let clearing = selected_environment.is_none();
        let result = self.workspace.set_environment(selected_environment);
        let session_changed =
            result.is_ok() && self.workspace.session_generation() != session_gen_before;
        if session_changed {
            self.session.reset_for_session_change(false);
        }
        if result.is_ok() && self.sync_last_env() {
            self.flush_state();
        }
        let message = match (clearing, had_session && session_changed) {
            (true, true) => "Environment cleared · buffer saved · session state cleared",
            (true, false) => "Environment cleared · buffer saved",
            (false, true) => "Environment selected · buffer saved · session state cleared",
            (false, false) => "Environment selected · buffer saved",
        };
        self.report(result, message);
    }

    pub(super) fn show_response_panel(&mut self, ui: &mut egui::Ui, modal_open: bool, p: &Palette) {
        let split_before = self.prefs.split;
        let mut response_action = None;
        match self.prefs.split {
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
                        response_action = self.session.response.show(ui, &mut self.prefs.split);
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
                        response_action = self.session.response.show(ui, &mut self.prefs.split);
                    });
            }
        }
        if self.prefs.split != split_before {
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
        let paired_meta = self.caches.paired_http_meta(&self.workspace);
        let cached_keys = self.workspace.cached_responses().keys_arc();
        let responses_rev = self.workspace.cached_responses().revision();
        let env_names_error = self.workspace.env_names_error().map(str::to_owned);
        let mut cursor_index = self.workspace.cursor_index();
        let any_sending = self.session.is_sending();
        let sending_block_ref = self.session.sending_block.clone();
        let mut card_send_index: Option<usize> = None;
        let mut header_action: Option<EditorHeaderAction> = None;
        let mut pin_toggled: Option<bool> = None;
        let mut block_mutations: Vec<BlockMutation> = Vec::new();
        let mut prefs_dirty = false;
        let workspace_trusted = root
            .as_deref()
            .is_some_and(|r| self.state.is_workspace_trusted(r));
        let paired_rerun_target = paired_http.as_ref().map(|http_path| {
            self.session
                .last_http_block
                .get(http_path)
                .map(|(idx, name)| (*idx, name.clone()))
                .or_else(|| {
                    paired_meta
                        .as_deref()
                        .and_then(|meta| meta.blocks.first())
                        .map(|block| (block.index, block.name.clone()))
                })
                .unwrap_or_else(|| {
                    (
                        0,
                        http_path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                    )
                })
        });
        let paired_rerun_index = paired_rerun_target.as_ref().map(|(idx, _)| *idx);
        let paired_rerun_label = paired_rerun_target.map(|(_, name)| name);
        let cached_doc = if self.prefs.editor_mode == EditorViewMode::Cards {
            self.ensure_reconciled_document()
        } else {
            self.caches.cached_document(&self.workspace)
        };
        let send_all_progress = self.session.send_all_progress();
        let buffer_dirty = self.workspace.buffer().is_some_and(EditorBuffer::is_dirty);
        let workspace_files = self.caches.workspace_files(&self.workspace);
        let script_diagnostics = self.caches.script_diagnostics(
            ctx,
            &self.workspace,
            paired_http.as_deref(),
            paired_meta.as_deref(),
        );
        let http_in_raw_mode = self.workspace.buffer().is_some_and(|b| {
            b.syntax_kind() == SyntaxKind::Http && self.prefs.editor_mode == EditorViewMode::Raw
        });
        let http_diagnostics = if http_in_raw_mode {
            self.caches
                .http_diagnostics(ctx, &self.workspace, cached_doc.as_deref())
        } else {
            Arc::new(Vec::new())
        };
        let line_markers = match self.workspace.buffer().map(EditorBuffer::syntax_kind) {
            Some(SyntaxKind::Js) => self
                .workspace
                .buffer()
                .map(|b| {
                    collect_js_line_markers(
                        b.path(),
                        buffer_dirty,
                        &script_diagnostics,
                        self.session.response.script_report(),
                    )
                })
                .unwrap_or_default(),
            Some(SyntaxKind::Http) if http_in_raw_mode => {
                collect_http_line_markers(&http_diagnostics)
            }
            _ => Vec::new(),
        };
        let diagnostic_counts = count_marker_severities(&line_markers);
        let http_request_ids: Vec<String> = cached_doc
            .as_deref()
            .map(reqdeck_core::http_lang::catalog::named_request_ids)
            .unwrap_or_default();
        let variable_inspector = prepared_variables.as_ref().map(|(_, lazy)| lazy);

        egui::CentralPanel::default()
            .frame(theme::editor_frame(p))
            .show(ui, |ui| {
                if modal_open {
                    ui.disable();
                }
                let (buffer_opt, cached_responses_ref) =
                    self.workspace.buffer_and_cached_responses_mut();
                if let Some(buffer) = buffer_opt {
                    let is_http = buffer.syntax_kind() == SyntaxKind::Http;
                    let is_js = buffer.syntax_kind() == SyntaxKind::Js;
                    let is_active_env = selected_env.as_deref() == Some(buffer.path());
                    let active_path = buffer.path().to_path_buf();
                    // Release render caches on inactive files and cap retained per-file editor states.
                    if self.code_editors.len() > 1 {
                        for (path, state) in &mut self.code_editors {
                            if path != &active_path {
                                state.clear_render_caches();
                            }
                        }
                        if self.code_editors.len() > 32 {
                            self.code_editors.retain(|path, _| path == &active_path);
                        }
                    }
                    let editor_state = self.code_editors.entry(active_path.clone()).or_default();
                    let showing_http_raw = is_http
                        && (self.prefs.editor_mode == EditorViewMode::Raw
                            || self.cards.is_raw_fallback(buffer.path()));
                    let raw_fold_controls = if showing_http_raw {
                        crate::code_editor::sync_folds(
                            buffer,
                            editor_state,
                            editor::EditorHighlightContext {
                                known: known_vars.as_deref(),
                                known_rev: Some(known_rev),
                                cached_responses: Some(&cached_keys),
                                responses_rev: Some(responses_rev),
                                word_wrap: self.prefs.editor_word_wrap,
                            },
                        );
                        editor_state.has_folds().then(|| {
                            (
                                editor_state.can_collapse_all(),
                                editor_state.can_expand_all(),
                            )
                        })
                    } else {
                        None
                    };
                    let paired_blocks = paired_meta
                        .as_deref()
                        .map(|m| m.blocks.as_slice())
                        .unwrap_or(&[]);
                    let paired_request_ids = paired_meta
                        .as_deref()
                        .map(|m| m.request_ids.as_slice())
                        .unwrap_or(&[]);
                    let header_out = show_editor_header(
                        ui,
                        EditorHeaderCtx {
                            is_http,
                            is_js,
                            is_active_env,
                            buffer_dirty,
                            cursor_index,
                            cached_doc: cached_doc.as_deref(),
                            scripts_enabled: self.scripts_enabled,
                            workspace_trusted,
                            has_sidecar,
                            paired_http: paired_http.as_deref(),
                            paired_rerun_label: paired_rerun_label.as_deref(),
                            paired_rerun_index,
                            paired_blocks,
                            paired_request_ids,
                            diagnostic_counts,
                            any_sending,
                            send_all_progress,
                            raw_fold_controls,
                        },
                        buffer,
                        EditorHeaderState {
                            cards: &mut self.cards,
                            prefs: &mut self.prefs,
                            js_api_ref_filter: &mut self.js_api_ref_filter,
                            http_syntax_ref_filter: &mut self.http_syntax_ref_filter,
                        },
                        p,
                    );
                    header_action = header_out.action;
                    prefs_dirty = header_out.prefs_changed;
                    block_mutations.extend(header_out.mutations);
                    if let Some(error) = &env_names_error {
                        ui.colored_label(p.danger, error);
                    }
                    ui.add_space(2.0);
                    theme::hairline(ui, p);
                    ui.add_space(4.0);
                    if is_http && self.prefs.editor_mode == EditorViewMode::Cards {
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
                                raw_editor: editor_state,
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
                                raw_word_wrap: self.prefs.editor_word_wrap,
                            },
                        );
                        block_mutations.extend(card_output.mutations);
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
                            Some(CardAction::CopyCurl { index, resolve }) => {
                                self.copy_request_as_curl(ctx, Some(index), resolve);
                            }
                            Some(CardAction::OpenImportCurl) => {
                                self.open_curl_import_dialog();
                            }
                            None => {}
                        }
                    } else {
                        let scroll = if self.prefs.editor_word_wrap {
                            egui::ScrollArea::vertical()
                        } else {
                            egui::ScrollArea::both()
                        };
                        scroll
                            .id_salt((&root, buffer.path()))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let id = egui::Id::unique((&root, buffer.path()));
                                let raw_jump = self
                                    .pending_raw_jump
                                    .as_ref()
                                    .filter(|jump| jump.path.as_path() == buffer.path())
                                    .map(|jump| jump.char_index);
                                if let Some(jump_char) = raw_jump {
                                    let start_byte = reqdeck_core::code_editor::char_index_to_byte(
                                        buffer.text(),
                                        jump_char,
                                    );
                                    editor_state.jump_to(
                                        buffer,
                                        start_byte,
                                        None,
                                        crate::code_editor::state::ScrollRequest::Center,
                                    );
                                    editor_state.request_focus = true;
                                    self.pending_raw_jump = None;
                                    self.focus_editor = false;
                                } else if self.focus_editor {
                                    editor_state.request_focus = true;
                                    self.focus_editor = false;
                                }
                                let completion_provider = if is_js {
                                    Some(CompletionProvider::Js(
                                        reqdeck_core::script::complete::CompletionContext {
                                            paired_request_ids,
                                            known_vars: known_vars.as_deref(),
                                        },
                                    ))
                                } else if is_http {
                                    Some(CompletionProvider::Http(
                                        reqdeck_core::http_lang::complete::HttpCompletionContext {
                                            current_file: &active_path,
                                            known_vars: known_vars.as_deref(),
                                            request_ids: &http_request_ids,
                                            cached_responses: Some(cached_responses_ref),
                                            workspace_files: &workspace_files,
                                        },
                                    ))
                                } else {
                                    None
                                };
                                let completion_enabled =
                                    completion_provider.is_some() && !modal_open;
                                let was_popup_active = completion_enabled
                                    && self.completion_popup.is_active_for(buffer.path());
                                if let Some(provider) = completion_provider
                                    && !modal_open
                                {
                                    self.completion_popup.handle_keys_before_editor(
                                        ui.ctx(),
                                        id,
                                        buffer,
                                        editor_state,
                                        provider,
                                    );
                                }
                                let suppress_completion_keys = was_popup_active
                                    || (completion_enabled
                                        && self.completion_popup.is_active_for(buffer.path()));
                                let gutter_actions: Vec<crate::code_editor::EditorGutterAction> =
                                    if is_http && let Some(doc) = cached_doc.as_deref() {
                                        editor_state.sync_buffer(buffer);
                                        doc.blocks
                                            .iter()
                                            .enumerate()
                                            .filter_map(|(index, block)| {
                                                let layout = block.layout.as_ref()?;
                                                let req_byte = layout
                                                    .method_range
                                                    .as_ref()
                                                    .map_or(layout.url_range.start, |r| r.start);
                                                let line =
                                                    editor_state.line_index.byte_to_line(req_byte);
                                                let active = sending_block_ref
                                                    .as_ref()
                                                    .is_some_and(|(p, idx)| {
                                                        p.as_path() == buffer.path()
                                                            && *idx == index
                                                    });
                                                Some(crate::code_editor::EditorGutterAction {
                                                    line,
                                                    index,
                                                    tooltip: format!("Send: {}", block.name),
                                                    active,
                                                    enabled: !any_sending,
                                                })
                                            })
                                            .collect()
                                    } else {
                                        Vec::new()
                                    };
                                let output = crate::code_editor::show_with_options(
                                    ui,
                                    buffer,
                                    editor_state,
                                    crate::code_editor::CodeEditorOptions {
                                        id,
                                        highlight: editor::EditorHighlightContext {
                                            known: known_vars.as_deref(),
                                            known_rev: Some(known_rev),
                                            cached_responses: Some(&cached_keys),
                                            responses_rev: Some(responses_rev),
                                            word_wrap: self.prefs.editor_word_wrap,
                                        },
                                        variables: variable_inspector,
                                        line_markers: &line_markers,
                                        gutter_actions: &gutter_actions,
                                        suppress_completion_keys,
                                    },
                                );
                                if let Some(index) = output.clicked_gutter_action {
                                    card_send_index = Some(index);
                                }
                                if let Some(provider) = completion_provider
                                    && !modal_open
                                {
                                    self.completion_popup.update_after_editor(
                                        buffer,
                                        editor_state,
                                        &output,
                                        provider,
                                    );
                                    self.completion_popup.show_popup(
                                        ui.ctx(),
                                        output.caret_rect,
                                        buffer,
                                        editor_state,
                                    );
                                } else {
                                    self.completion_popup.close();
                                }
                                cursor_index = editor_state.head_char_index(buffer);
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
        let pin_renamed = self.apply_block_mutations(&block_mutations);
        if prefs_dirty {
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
            Some(EditorHeaderAction::SendBlock(index)) => {
                self.start_request(ctx, Some(index));
            }
            Some(EditorHeaderAction::SendAll) => {
                self.start_send_all(ctx);
            }
            Some(EditorHeaderAction::CancelSend) => {
                self.cancel_in_flight();
                ctx.request_repaint();
            }
            Some(EditorHeaderAction::SendPairedBlock(http_path, block_index)) => {
                self.reconcile_active_buffer();
                self.start_paired_http_request(ctx, http_path, Some(block_index));
            }
            Some(EditorHeaderAction::InsertSnippet(insertion)) => {
                if let Some(buffer) = self.workspace.buffer_mut() {
                    let plan = editor_snippets::plan_snippet_insertion(
                        buffer.text(),
                        cursor_index,
                        &insertion,
                    );
                    let path = buffer.path().to_path_buf();
                    let now_ms = (ctx.input(|i| i.time).max(0.0) * 1000.0) as u64;
                    let editor_state = self.code_editors.entry(path).or_default();
                    editor_state.insert_snippet(
                        buffer,
                        plan.range,
                        &plan.replacement,
                        plan.selection,
                        now_ms,
                    );
                    editor_state.request_focus = true;
                    self.workspace.set_cursor_index(plan.start_char);
                    self.pending_raw_jump = None;
                    self.focus_editor = false;
                    self.status = format!("Inserted {}", insertion.label);
                    ctx.request_repaint();
                }
            }
            Some(EditorHeaderAction::CopyCurl { resolve }) => {
                self.copy_request_as_curl(ctx, None, resolve);
            }
            Some(EditorHeaderAction::OpenImportCurl) => {
                self.open_curl_import_dialog();
            }
            Some(EditorHeaderAction::CollapseAllJson) => {
                if let Some(buffer) = self.workspace.buffer() {
                    let path = buffer.path().to_path_buf();
                    if let Some(editor_state) = self.code_editors.get_mut(&path) {
                        editor_state.collapse_all_folds(buffer.text());
                        ctx.request_repaint();
                    }
                }
            }
            Some(EditorHeaderAction::ExpandAllJson) => {
                if let Some(buffer) = self.workspace.buffer() {
                    let path = buffer.path().to_path_buf();
                    if let Some(editor_state) = self.code_editors.get_mut(&path) {
                        editor_state.expand_all_folds();
                        ctx.request_repaint();
                    }
                }
            }
            Some(EditorHeaderAction::JumpNextDiagnostic) => {
                if !line_markers.is_empty()
                    && let Some(buffer) = self.workspace.buffer()
                {
                    let mut lines: Vec<usize> = line_markers.iter().map(|m| m.line).collect();
                    lines.dedup();
                    let idx = self.diagnostic_jump_index % lines.len();
                    let target_line = lines[idx];
                    self.diagnostic_jump_index = (idx + 1) % lines.len();
                    let char_index =
                        reqdeck_core::editor::line_start_char_index(buffer.text(), target_line);
                    self.pending_raw_jump = Some(super::RawJump {
                        path: buffer.path().to_path_buf(),
                        char_index,
                    });
                    self.focus_editor = true;
                    ctx.request_repaint();
                }
            }
            None => {}
        }

        card_send_index
    }
}

fn collect_http_line_markers(
    diags: &[reqdeck_core::http_lang::diagnostics::HttpDiagnostic],
) -> Vec<crate::code_editor::EditorLineMarker> {
    use crate::code_editor::{EditorLineMarker, MarkerSeverity};
    use reqdeck_core::http_lang::diagnostics::DiagnosticSeverity;

    let mut markers: Vec<EditorLineMarker> = diags
        .iter()
        .map(|d| EditorLineMarker {
            line: d.line.saturating_sub(1),
            severity: match d.severity {
                DiagnosticSeverity::Error => MarkerSeverity::Error,
                DiagnosticSeverity::Warning => MarkerSeverity::Warning,
            },
            message: d.message.clone(),
        })
        .collect();
    markers.sort_by(|a, b| {
        a.line
            .cmp(&b.line)
            .then_with(|| a.severity.cmp(&b.severity))
            .then_with(|| a.message.cmp(&b.message))
    });
    markers.dedup();
    markers
}

fn collect_js_line_markers(
    buffer_path: &Path,
    buffer_dirty: bool,
    diags: &[reqdeck_core::script::diagnostics::ScriptDiagnostic],
    report: Option<&reqdeck_core::script::HookReport>,
) -> Vec<crate::code_editor::EditorLineMarker> {
    use crate::code_editor::{EditorLineMarker, MarkerSeverity};
    use reqdeck_core::script::diagnostics::DiagnosticSeverity;

    let mut markers: Vec<EditorLineMarker> = diags
        .iter()
        .map(|d| EditorLineMarker {
            line: d.line.saturating_sub(1),
            severity: match d.severity {
                DiagnosticSeverity::Error => MarkerSeverity::Error,
                DiagnosticSeverity::Warning => MarkerSeverity::Warning,
            },
            message: d.message.clone(),
        })
        .collect();

    if let Some(report) = report
        && report.script_path.as_deref() == Some(buffer_path)
    {
        let prefix = if buffer_dirty { "Last run: " } else { "" };
        for hook in &report.hooks {
            if let Some(err) = &hook.error
                && let Some(loc) = &err.location
            {
                markers.push(EditorLineMarker {
                    line: loc.line.saturating_sub(1),
                    severity: MarkerSeverity::Error,
                    message: format!("{prefix}{}", err.message),
                });
            }
        }
        for test in &report.tests {
            if !test.passed
                && let Some(loc) = &test.location
            {
                let msg = test
                    .error
                    .as_deref()
                    .map(|e| format!("{prefix}Test `{}` failed: {e}", test.name))
                    .unwrap_or_else(|| format!("{prefix}Test `{}` failed", test.name));
                markers.push(EditorLineMarker {
                    line: loc.line.saturating_sub(1),
                    severity: MarkerSeverity::Error,
                    message: msg,
                });
            }
        }
    }

    markers.sort_by(|a, b| {
        a.line
            .cmp(&b.line)
            .then_with(|| a.severity.cmp(&b.severity))
            .then_with(|| a.message.cmp(&b.message))
    });
    markers.dedup();
    markers
}

fn count_marker_severities(markers: &[crate::code_editor::EditorLineMarker]) -> (usize, usize) {
    use crate::code_editor::MarkerSeverity;
    let mut errors = 0usize;
    let mut warnings = 0usize;
    for marker in markers {
        match marker.severity {
            MarkerSeverity::Error => errors += 1,
            MarkerSeverity::Warning => warnings += 1,
        }
    }
    (errors, warnings)
}

enum EditorHeaderAction {
    OpenFile(PathBuf),
    CreateSidecar(PathBuf),
    SendCurrent,
    SendBlock(usize),
    SendAll,
    CancelSend,
    SendPairedBlock(PathBuf, usize),
    InsertSnippet(SnippetInsertion),
    CopyCurl { resolve: bool },
    OpenImportCurl,
    CollapseAllJson,
    ExpandAllJson,
    JumpNextDiagnostic,
}

struct EditorHeaderCtx<'a> {
    is_http: bool,
    is_js: bool,
    is_active_env: bool,
    buffer_dirty: bool,
    cursor_index: usize,
    cached_doc: Option<&'a parser::Document>,
    scripts_enabled: bool,
    workspace_trusted: bool,
    has_sidecar: bool,
    paired_http: Option<&'a Path>,
    paired_rerun_label: Option<&'a str>,
    paired_rerun_index: Option<usize>,
    paired_blocks: &'a [PairedRequestSummary],
    paired_request_ids: &'a [String],
    diagnostic_counts: (usize, usize),
    any_sending: bool,
    send_all_progress: Option<(usize, usize)>,
    raw_fold_controls: Option<(bool, bool)>,
}

#[derive(Default)]
struct EditorHeaderOutput {
    action: Option<EditorHeaderAction>,
    prefs_changed: bool,
    mutations: Vec<BlockMutation>,
}

fn show_word_wrap_button(ui: &mut egui::Ui, active: bool, p: &Palette) -> bool {
    let tip = if active {
        "Disable word wrap"
    } else {
        "Wrap long lines to fit editor width"
    };
    theme::icon_button(
        ui,
        crate::icons::TEXT_WRAP,
        "Editor word wrap",
        active,
        true,
        p,
    )
    .on_hover_text(tip)
    .clicked()
}

fn show_diagnostic_pill(
    ui: &mut egui::Ui,
    diagnostic_counts: (usize, usize),
    hover_text: &str,
    p: &Palette,
) -> bool {
    let (err_count, warn_count) = diagnostic_counts;
    if err_count == 0 && warn_count == 0 {
        return false;
    }
    let label = match (err_count, warn_count) {
        (e, 0) => format!("{e} {}", if e == 1 { "error" } else { "errors" }),
        (0, w) => format!("{w} {}", if w == 1 { "warning" } else { "warnings" }),
        (e, w) => format!(
            "{e} {} · {w} {}",
            if e == 1 { "error" } else { "errors" },
            if w == 1 { "warning" } else { "warnings" }
        ),
    };
    let pill_color = if err_count > 0 { p.danger } else { p.warning };
    let pill = egui::Button::new(
        egui::RichText::new(label)
            .small()
            .strong()
            .color(pill_color),
    )
    .fill(p.adaptive_tint(pill_color, 32, 26))
    .stroke(egui::Stroke::new(1.0, p.adaptive_tint(pill_color, 95, 80)))
    .corner_radius(10.0);
    ui.add(pill).on_hover_text(hover_text).clicked()
}

/// Truncate `text` with a trailing `…` so its rendered width in `font` stays within `max_width`.
fn truncate_to_width(ui: &egui::Ui, text: &str, font: &egui::FontId, max_width: f32) -> String {
    let measure = |s: &str| {
        ui.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(s.to_owned(), font.clone(), egui::Color32::PLACEHOLDER)
                .size()
                .x
        })
    };
    if measure(text) <= max_width {
        return text.to_owned();
    }
    let ellipsis_w = measure("…");
    let budget = (max_width - ellipsis_w).max(0.0);
    let ends: Vec<usize> = text
        .char_indices()
        .map(|(idx, ch)| idx + ch.len_utf8())
        .collect();
    let fit_count = ends.partition_point(|&end| measure(&text[..end]) <= budget);
    let best_end = fit_count.checked_sub(1).map_or(0, |i| ends[i]);
    let mut out = text[..best_end].trim_end().to_owned();
    out.push('…');
    out
}

/// Build the editor header file path [`LayoutJob`], collapsing the parent directory to `…/`
/// when the full path would overflow `max_width` so the filename remains readable.
fn build_editor_path_job(
    ui: &egui::Ui,
    posix_path: &str,
    max_width: f32,
    p: &Palette,
) -> (egui::text::LayoutJob, f32) {
    let body_font = egui::TextStyle::Body.resolve(ui.style());
    let parent_and_name = posix_path
        .rsplit_once('/')
        .filter(|(parent, _)| !parent.is_empty());

    let mut full_job = egui::text::LayoutJob::default();
    if let Some((parent, file_name)) = parent_and_name {
        full_job.append(
            &format!("{parent}/"),
            0.0,
            egui::TextFormat::simple(body_font.clone(), p.weak),
        );
        full_job.append(
            file_name,
            0.0,
            egui::TextFormat::simple(body_font.clone(), p.text),
        );
    } else {
        full_job.append(
            posix_path,
            0.0,
            egui::TextFormat::simple(body_font.clone(), p.text),
        );
    }

    let full_w = ui
        .fonts_mut(|fonts| fonts.layout_job(full_job.clone()))
        .size()
        .x;
    if full_w <= max_width {
        return (full_job, full_w);
    }

    if let Some((_, file_name)) = parent_and_name {
        let mut collapsed_job = egui::text::LayoutJob::default();
        collapsed_job.append(
            "…/",
            0.0,
            egui::TextFormat::simple(body_font.clone(), p.weak),
        );
        collapsed_job.append(file_name, 0.0, egui::TextFormat::simple(body_font, p.text));
        let collapsed_w = ui
            .fonts_mut(|fonts| fonts.layout_job(collapsed_job.clone()))
            .size()
            .x;
        return (collapsed_job, collapsed_w);
    }

    (full_job, full_w)
}

struct SidecarPill {
    label: String,
    compact_label: String,
    fg: egui::Color32,
    bg: egui::Color32,
    tip: String,
    action: EditorHeaderAction,
}

struct EditorHeaderState<'a> {
    cards: &'a mut CardViewState,
    prefs: &'a mut UiPreferences,
    js_api_ref_filter: &'a mut String,
    http_syntax_ref_filter: &'a mut String,
}

fn show_editor_header(
    ui: &mut egui::Ui,
    ctx: EditorHeaderCtx<'_>,
    buffer: &mut EditorBuffer,
    state: EditorHeaderState<'_>,
    p: &Palette,
) -> EditorHeaderOutput {
    let EditorHeaderState {
        cards,
        prefs,
        js_api_ref_filter,
        http_syntax_ref_filter,
    } = state;
    let EditorHeaderCtx {
        is_http,
        is_js,
        is_active_env,
        buffer_dirty,
        cursor_index,
        cached_doc,
        scripts_enabled,
        workspace_trusted,
        has_sidecar,
        paired_http,
        paired_rerun_label,
        paired_rerun_index,
        paired_blocks,
        paired_request_ids,
        diagnostic_counts,
        any_sending,
        send_all_progress,
        raw_fold_controls,
    } = ctx;
    let mut out = EditorHeaderOutput::default();
    let prefs_changed = &mut out.prefs_changed;
    let mutations = &mut out.mutations;
    let mut header_action = None;

    let line_label = format!(
        "line {}",
        parser::cursor_line(buffer.text(), cursor_index) + 1
    );
    let mut has_action_row = is_js;

    // Row 1: File identity (icon, smart path, Modified & sidecar pills) + Cards|Raw toggle
    // (or compact line/wrap controls for plain/.env files that do not need Row 2).
    ui.horizontal(|ui| {
        ui.set_min_height(24.0);
        ui.spacing_mut().item_spacing.x = 6.0;
        let row1_width = ui.available_width();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if is_http {
                let prev_mode = prefs.editor_mode;
                let (cards_resp, raw_resp) = theme::segmented_toggle(
                    ui,
                    (
                        crate::icons::LAYOUT_LIST,
                        "Cards",
                        prefs.editor_mode == EditorViewMode::Cards,
                    ),
                    (
                        crate::icons::CODE,
                        "Raw",
                        prefs.editor_mode == EditorViewMode::Raw,
                    ),
                    p,
                );
                let cards_clicked = cards_resp
                    .on_hover_text("Show collapsible per-request cards")
                    .clicked();
                let raw_clicked = raw_resp
                    .on_hover_text("Edit full .http file as plain text")
                    .clicked();
                if cards_clicked {
                    prefs.editor_mode = EditorViewMode::Cards;
                    cards.exit_raw_fallback(buffer.path());
                } else if raw_clicked {
                    prefs.editor_mode = EditorViewMode::Raw;
                }
                if (raw_clicked || cards_clicked) && prefs.editor_mode != prev_mode {
                    *prefs_changed = true;
                    if prefs.editor_mode == EditorViewMode::Raw
                        && let Some(index) = buffer.edit_text_if_changed(|path, text| {
                            let renamed = cards.commit_active_rename(path, text);
                            let changed = renamed.is_some();
                            (renamed, changed)
                        })
                    {
                        mutations.push(BlockMutation::Renamed { index });
                    }
                    ui.ctx().request_repaint();
                }

                let showing_raw = prefs.editor_mode == EditorViewMode::Raw
                    || cards.is_raw_fallback(buffer.path());
                has_action_row = showing_raw;
                if !showing_raw
                    && let Some(summary) =
                        cached_doc.and_then(|doc| cards.header_summary(buffer.path(), doc))
                {
                    ui.label(egui::RichText::new(summary).small().color(p.weak));
                }
            } else if !is_js {
                if show_word_wrap_button(ui, prefs.editor_word_wrap, p) {
                    prefs.editor_word_wrap = !prefs.editor_word_wrap;
                    *prefs_changed = true;
                }
                if row1_width >= 240.0 {
                    ui.label(egui::RichText::new(&line_label).small().color(p.weak));
                }
            }

            let sidecar_pill = if is_http {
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
                    Some(SidecarPill {
                        label: pill_name,
                        compact_label: "JS".to_owned(),
                        fg,
                        bg: p.pill_bg(fg),
                        tip,
                        action: EditorHeaderAction::OpenFile(sidecar),
                    })
                } else {
                    Some(SidecarPill {
                        label: "+ Script".to_owned(),
                        compact_label: "+ JS".to_owned(),
                        fg: p.weak,
                        bg: p.surface_hover(),
                        tip: format!(
                            "Create paired script {}",
                            reqdeck_core::fs_safe::format_posix_path(&discover::sidecar_path(
                                buffer.path()
                            ))
                        ),
                        action: EditorHeaderAction::CreateSidecar(buffer.path().to_path_buf()),
                    })
                }
            } else {
                paired_http.map(|http_path| {
                    let http_name = http_path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    SidecarPill {
                        label: format!("← {http_name}"),
                        compact_label: "← .http".to_owned(),
                        fg: p.accent,
                        bg: p.pill_bg(p.accent),
                        tip: format!(
                            "Switch back to {}",
                            reqdeck_core::fs_safe::format_posix_path(http_path)
                        ),
                        action: EditorHeaderAction::OpenFile(http_path.to_path_buf()),
                    }
                })
            };

            let left_rect = ui.available_rect_before_wrap();
            ui.allocate_ui_with_layout(
                egui::vec2(left_rect.width().max(1.0), left_rect.height().max(24.0)),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let item_gap = ui.spacing().item_spacing.x;

                    let (file_glyph, file_color) =
                        theme::file_icon(buffer.path(), is_active_env, p);
                    ui.label(
                        crate::icons::rich(ui.ctx(), file_glyph)
                            .size(14.0)
                            .color(file_color),
                    );

                    // Reserve space for trailing badges so the file path collapses/truncates
                    // before pills can spill over right-aligned controls. When narrow, switch
                    // the sidecar pill to its compact display text while preserving its full
                    // accessible label and tooltip.
                    let avail_after_icon = ui.available_width();
                    let modified_w = if buffer_dirty {
                        item_gap + theme::pill_size(ui, "Modified").x
                    } else {
                        0.0
                    };
                    let (use_compact_sidecar, sidecar_w) = if let Some(pill) = &sidecar_pill {
                        let full_w = item_gap + theme::pill_size(ui, &pill.label).x;
                        if avail_after_icon - modified_w - full_w >= 64.0 {
                            (false, full_w)
                        } else {
                            let compact_w = item_gap + theme::pill_size(ui, &pill.compact_label).x;
                            (true, compact_w)
                        }
                    } else {
                        (false, 0.0)
                    };

                    let trailing_w = modified_w + sidecar_w;
                    let path_max_w = (avail_after_icon - trailing_w).max(0.0);
                    let posix_path = reqdeck_core::fs_safe::format_posix_path(buffer.path());
                    if path_max_w >= 24.0 {
                        let (path_job, path_w) =
                            build_editor_path_job(ui, &posix_path, path_max_w, p);
                        let label_w = (path_w + 1.0).min(path_max_w).max(1.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(label_w, ui.available_height()),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.add(egui::Label::new(path_job).truncate())
                                    .on_hover_text(&posix_path);
                            },
                        );
                    }

                    if buffer_dirty {
                        theme::pill(ui, "Modified", p.warning, p.pill_bg(p.warning))
                            .on_hover_text("Saves when switching files or closing the window");
                    }
                    if let Some(pill) = sidecar_pill {
                        let display_text = if use_compact_sidecar {
                            pill.compact_label.as_str()
                        } else {
                            pill.label.as_str()
                        };
                        if theme::clickable_pill_accessible(
                            ui,
                            display_text,
                            &pill.label,
                            pill.fg,
                            pill.bg,
                        )
                        .on_hover_text(&pill.tip)
                        .clicked()
                        {
                            header_action = Some(pill.action);
                        }
                    }
                },
            );
        });
    });

    // Row 2: Editor actions & tools for `.http` Raw mode and `.http.js` scripts.
    // Left actions wrap cleanly onto a second sub-row on very narrow panes so no button
    // or diagnostic pill is ever clipped out of reach.
    if has_action_row {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.set_min_height(26.0);
            ui.spacing_mut().item_spacing.x = 6.0;
            let show_line_label = ui.available_width() >= 420.0;

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                // Anchor right-side controls vertically centered in a 26px strip at the top-right
                // so they stay aligned with the first row of actions even if left actions wrap.
                ui.horizontal(|ui| {
                    ui.set_min_height(26.0);
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if is_http {
                        let request_count = cached_doc.map_or(0, |doc| doc.blocks.len());
                        let can_copy_curl = cached_doc.is_some_and(|doc| {
                            let line = parser::cursor_line(buffer.text(), cursor_index);
                            parser::block_at_cursor(&doc.blocks, line)
                                .or_else(|| (doc.blocks.len() == 1).then(|| &doc.blocks[0]))
                                .is_some_and(|block| block.request.is_ok())
                        });
                        let raw_more_popup_id = egui::Id::unique("reqdeck_raw_more_popup");
                        let raw_more_open = egui::Popup::is_id_open(ui.ctx(), raw_more_popup_id);
                        let raw_more_btn = theme::icon_button(
                            ui,
                            crate::icons::ELLIPSIS,
                            "Raw actions",
                            raw_more_open,
                            true,
                            p,
                        )
                        .on_hover_text(
                            "More raw editor actions (Send All, cURL, JSON folds, Wrap)",
                        );
                        egui::Popup::menu(&raw_more_btn)
                            .id(raw_more_popup_id)
                            .align(egui::RectAlign::BOTTOM_END)
                            .gap(6.0)
                            .width(236.0)
                            .frame(theme::dropdown_frame(p))
                            .show(|ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(6.0, 2.0);
                                if request_count > 1 {
                                    if theme::dropdown_item(
                                        ui,
                                        crate::icons::SEND,
                                        &format!("Send all {request_count} requests"),
                                        None,
                                        !any_sending,
                                        None,
                                        p,
                                    )
                                    .on_hover_text("Send all requests in this file sequentially")
                                    .clicked()
                                    {
                                        header_action = Some(EditorHeaderAction::SendAll);
                                        ui.close();
                                    }
                                    theme::dropdown_divider(ui, p);
                                }
                                if theme::dropdown_item(
                                    ui,
                                    crate::icons::COPY,
                                    "Copy as cURL",
                                    None,
                                    can_copy_curl,
                                    None,
                                    p,
                                )
                                .on_hover_text("Keep {{variable}} placeholders as-is")
                                .clicked()
                                {
                                    header_action =
                                        Some(EditorHeaderAction::CopyCurl { resolve: false });
                                    ui.close();
                                }
                                if theme::dropdown_item(
                                    ui,
                                    crate::icons::COPY,
                                    "Copy as cURL (resolved)",
                                    None,
                                    can_copy_curl,
                                    None,
                                    p,
                                )
                                .on_hover_text(
                                    "Expand variables, $env, response refs, and <@ templates",
                                )
                                .clicked()
                                {
                                    header_action =
                                        Some(EditorHeaderAction::CopyCurl { resolve: true });
                                    ui.close();
                                }
                                if theme::dropdown_item(
                                    ui,
                                    crate::icons::IMPORT,
                                    "Import cURL…",
                                    None,
                                    true,
                                    None,
                                    p,
                                )
                                .on_hover_text("Paste a cURL command as a .http request")
                                .clicked()
                                {
                                    header_action = Some(EditorHeaderAction::OpenImportCurl);
                                    ui.close();
                                }
                                theme::dropdown_divider(ui, p);
                                if let Some((can_collapse, can_expand)) = raw_fold_controls {
                                    if theme::dropdown_item(
                                        ui,
                                        crate::icons::CHEVRONS_DOWN_UP,
                                        "Collapse JSON",
                                        None,
                                        can_collapse,
                                        None,
                                        p,
                                    )
                                    .on_hover_text("Collapse nested JSON folds")
                                    .clicked()
                                    {
                                        header_action = Some(EditorHeaderAction::CollapseAllJson);
                                        ui.close();
                                    }
                                    if theme::dropdown_item(
                                        ui,
                                        crate::icons::CHEVRONS_UP_DOWN,
                                        "Expand JSON",
                                        None,
                                        can_expand,
                                        None,
                                        p,
                                    )
                                    .on_hover_text("Expand all JSON folds")
                                    .clicked()
                                    {
                                        header_action = Some(EditorHeaderAction::ExpandAllJson);
                                        ui.close();
                                    }
                                }
                                let wrap_icon = if prefs.editor_word_wrap {
                                    crate::icons::CHECK
                                } else {
                                    crate::icons::TEXT_WRAP
                                };
                                if theme::dropdown_item(
                                    ui,
                                    wrap_icon,
                                    "Wrap lines",
                                    None,
                                    true,
                                    prefs.editor_word_wrap.then_some(p.accent),
                                    p,
                                )
                                .on_hover_text("Wrap long lines to fit editor width")
                                .clicked()
                                {
                                    prefs.editor_word_wrap = !prefs.editor_word_wrap;
                                    *prefs_changed = true;
                                    ui.close();
                                }
                            });

                        if let Some(insertion) = http_snippets::show_syntax_reference_button(
                            ui,
                            http_syntax_ref_filter,
                            p,
                        ) {
                            header_action = Some(EditorHeaderAction::InsertSnippet(insertion));
                        }
                        if let Some(insertion) =
                            http_snippets::show_snippets_button(ui, cached_doc, p)
                        {
                            header_action = Some(EditorHeaderAction::InsertSnippet(insertion));
                        }
                        if show_line_label {
                            ui.label(egui::RichText::new(&line_label).small().color(p.weak));
                        }
                    } else {
                        if show_word_wrap_button(ui, prefs.editor_word_wrap, p) {
                            prefs.editor_word_wrap = !prefs.editor_word_wrap;
                            *prefs_changed = true;
                        }
                        if show_line_label {
                            ui.label(egui::RichText::new(&line_label).small().color(p.weak));
                        }
                    }
                });

                let left_rect = ui.available_rect_before_wrap();
                ui.allocate_ui_with_layout(
                    egui::vec2(left_rect.width().max(1.0), 26.0),
                    egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                    |ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                        if is_http {
                            let active_block = cached_doc.and_then(|doc| {
                                let line = parser::cursor_line(buffer.text(), cursor_index);
                                doc.blocks
                                    .iter()
                                    .enumerate()
                                    .find(|(_, b)| b.lines.contains(&line))
                                    .or_else(|| doc.blocks.first().map(|b| (0, b)))
                            });
                            if let Some((current, total)) = send_all_progress {
                                if theme::accent_labeled_icon_button(
                                    ui,
                                    crate::icons::X,
                                    &format!("Cancel ({current}/{total})"),
                                    true,
                                    p,
                                )
                                .on_hover_text("Cancel Send All")
                                .clicked()
                                {
                                    header_action = Some(EditorHeaderAction::CancelSend);
                                }
                            } else if let Some((active_idx, block)) = active_block {
                                if theme::accent_labeled_icon_button(
                                    ui,
                                    crate::icons::SEND,
                                    "Send",
                                    !any_sending,
                                    p,
                                )
                                .on_hover_text(format!(
                                    "Send this request ({})",
                                    theme::shortcut_label("Enter")
                                ))
                                .clicked()
                                {
                                    header_action = Some(EditorHeaderAction::SendBlock(active_idx));
                                }

                                let title_max_w = (ui.available_width() - 4.0).max(0.0);
                                if title_max_w >= 48.0 {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&block.name).color(p.weak),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&block.name);
                                }
                            } else {
                                theme::accent_labeled_icon_button(
                                    ui,
                                    crate::icons::SEND,
                                    "Send",
                                    false,
                                    p,
                                )
                                .on_hover_text("Add a request to send");
                            }
                            if show_diagnostic_pill(
                                ui,
                                diagnostic_counts,
                                "Click to jump to next HTTP diagnostic",
                                p,
                            ) {
                                header_action = Some(EditorHeaderAction::JumpNextDiagnostic);
                            }
                        } else {
                            if let (Some(http_path), Some(rerun_name)) =
                                (paired_http, paired_rerun_label)
                            {
                                let accessible_label = format!("Re-run {rerun_name}");
                                let btn_font = egui::FontId::proportional(12.0);
                                let short_name =
                                    truncate_to_width(ui, rerun_name, &btn_font, 110.0);
                                let display_label = format!("Re-run {short_name}");
                                if theme::accent_labeled_icon_button_accessible(
                                    ui,
                                    crate::icons::SEND,
                                    &display_label,
                                    &accessible_label,
                                    !any_sending,
                                    p,
                                )
                                .on_hover_text(format!(
                                    "Save script & re-run `{rerun_name}` ({})",
                                    theme::shortcut_label("Enter")
                                ))
                                .clicked()
                                {
                                    header_action = Some(EditorHeaderAction::SendCurrent);
                                }

                                if paired_blocks.len() > 1 {
                                    let picker_id =
                                        egui::Id::unique("reqdeck_rerun_request_picker");
                                    let picker_open = egui::Popup::is_id_open(ui.ctx(), picker_id);
                                    let picker_btn = theme::icon_button(
                                        ui,
                                        crate::icons::CHEVRON_DOWN,
                                        "Choose request to re-run",
                                        picker_open,
                                        !any_sending,
                                        p,
                                    )
                                    .on_hover_text(
                                        "Choose which request in the paired .http file to run",
                                    );
                                    egui::Popup::menu(&picker_btn)
                                        .id(picker_id)
                                        .align(egui::RectAlign::BOTTOM_START)
                                        .gap(6.0)
                                        .width(260.0)
                                        .frame(theme::dropdown_frame(p))
                                        .show(|ui| {
                                            ui.spacing_mut().item_spacing = egui::vec2(6.0, 2.0);
                                            theme::dropdown_section(
                                                ui,
                                                "Run request from paired .http",
                                                p,
                                            );
                                            egui::ScrollArea::vertical()
                                                .max_height(300.0)
                                                .auto_shrink([false, true])
                                                .show(ui, |ui| {
                                                    for block in paired_blocks {
                                                        let selected =
                                                            paired_rerun_index == Some(block.index);
                                                        let label = match (
                                                            &block.method,
                                                            &block.request_id,
                                                        ) {
                                                            (Some(m), Some(id)) => {
                                                                format!(
                                                                    "{m} {} (#{id})",
                                                                    block.name
                                                                )
                                                            }
                                                            (Some(m), None) => {
                                                                format!("{m} {}", block.name)
                                                            }
                                                            (None, Some(id)) => {
                                                                format!("{} (#{id})", block.name)
                                                            }
                                                            (None, None) => block.name.clone(),
                                                        };
                                                        if theme::dropdown_check_item(
                                                            ui,
                                                            Some(crate::icons::SEND),
                                                            None,
                                                            &label,
                                                            selected,
                                                            p,
                                                        )
                                                        .clicked()
                                                        {
                                                            header_action = Some(
                                                                EditorHeaderAction::SendPairedBlock(
                                                                    http_path.to_path_buf(),
                                                                    block.index,
                                                                ),
                                                            );
                                                            ui.close();
                                                        }
                                                    }
                                                });
                                        });
                                }
                            }

                            if is_js {
                                if let Some(insertion) = js_snippets::show_snippets_button(
                                    ui,
                                    buffer.text(),
                                    paired_request_ids,
                                    p,
                                ) {
                                    header_action =
                                        Some(EditorHeaderAction::InsertSnippet(insertion));
                                }
                                if let Some(insertion) =
                                    js_snippets::show_api_reference_button(ui, js_api_ref_filter, p)
                                {
                                    header_action =
                                        Some(EditorHeaderAction::InsertSnippet(insertion));
                                }
                                if show_diagnostic_pill(
                                    ui,
                                    diagnostic_counts,
                                    "Click to jump to next script diagnostic",
                                    p,
                                ) {
                                    header_action = Some(EditorHeaderAction::JumpNextDiagnostic);
                                }
                            }
                        }
                    },
                );
            });
        });
    }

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
