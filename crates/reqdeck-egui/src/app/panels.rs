use super::{
    ReqDeckApp,
    editor_caches::PairedRequestSummary,
    modals::{ActiveModal, OpenPathModal},
    response_cache::{BlockKey, RequestIdentity, ResponseKey, block_signature},
};
use crate::{
    cards::{
        BlockMutation, CardAction, CardScripts, CardShowContext, CardViewState, EditorViewMode,
        HookChange, ScriptRunMode,
    },
    completion_popup::CompletionProvider,
    editor,
    editor_snippets::{self, SnippetInsertion},
    explorer::{ExplorerContext, ExplorerUiAction},
    http_snippets,
    import_dialog::ImportDialog,
    js_snippets, pins,
    postman_import_dialog::PostmanImportDialog,
    response::{ResponseAction, SplitDirection},
    theme::{self, ButtonTone, Palette, Tip as _},
    toolbar::{self, ScriptVarRow, SidebarWorkspaceContext, ToolbarAction, ToolbarContext},
};
use eframe::egui;
use reqdeck_core::{
    editor::{EditorBuffer, SyntaxKind},
    env,
    highlight::TokenKind,
    parser,
    response_ref::ResponseRef,
    script::{HookReport, ScriptLocation, discover},
    state::UiPreferences,
    workspace::EditorParts,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

impl ReqDeckApp {
    pub(super) fn show_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        modal_open: bool,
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
                    folder_picker_busy: self.folder_picker.is_some(),
                    session_count,
                    cached_entries: &cached_entries,
                    script_vars: &script_vars,
                    scripts_enabled: self.scripts_enabled,
                    sidebar_open: self.prefs.sidebar_open,
                    dark: self.prefs.dark,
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
                    ui.set_min_height(22.0);
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let small = |text: &str, color| egui::RichText::new(text).small().color(color);
                    let sending = self.session.is_sending();
                    let mut cancel_clicked = false;
                    let mut dismiss_clicked = false;
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if sending {
                            cancel_clicked =
                                theme::text_link(ui, "Cancel", 11.0, p.text, p).clicked();
                            ui.label(small("Sending", p.accent));
                        } else if self.error.is_some() {
                            dismiss_clicked =
                                theme::text_link(ui, "Dismiss", 11.0, p.text, p).clicked();
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            if let Some(error) = &self.error {
                                theme::status_dot(ui, p.danger);
                                ui.add(egui::Label::new(small(error, p.danger)).truncate())
                                    .on_hover_text(error);
                                return;
                            }
                            if self.folder_picker.is_some() {
                                ui.add(egui::Spinner::new().size(12.0));
                                ui.label(small("Choose a workspace folder…", p.weak));
                                return;
                            }
                            theme::status_dot(ui, if sending { p.accent } else { p.success });
                            ui.add(egui::Label::new(small(&self.status, p.weak)).truncate());
                            if buffer_dirty {
                                ui.label(small("· Unsaved changes", p.weak))
                                    .tip("Saves when you send, switch files, or close.", None);
                            }
                            if let Some(jump) = show_problems(ui, self.problems, p) {
                                self.problem_jump = Some(jump);
                                ui.ctx().request_repaint();
                            }
                        });
                    });
                    if dismiss_clicked {
                        self.error = None;
                    }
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
                .default_size(248.0)
                .min_size(170.0)
                .max_size(480.0)
                .frame(theme::sidebar_frame(p))
                .show(ui, |ui| {
                    if modal_open {
                        ui.disable();
                    }
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let ws_ctx = SidebarWorkspaceContext {
                        workspace_root: self.workspace.root(),
                        folder_picker_busy: self.folder_picker.is_some(),
                        workspace_trusted,
                    };
                    if let Some(action) = toolbar::show_sidebar_workspace(ui, &ws_ctx) {
                        workspace_action = Some(action);
                    }
                    ui.add_space(12.0);
                    let pins = self.state.pins();
                    let active_pin = active_pin
                        .as_ref()
                        .map(|(path, idx)| (path.as_path(), *idx));
                    let explorer_ctx = ExplorerContext {
                        has_workspace: self.workspace.root().is_some(),
                        entries: self.workspace.tree(),
                        tree_revision: self.workspace.tree_revision(),
                        selected: self.workspace.buffer().map(EditorBuffer::path),
                        selected_dirty: buffer_dirty,
                        selected_env: self.workspace.selected_environment(),
                        environments: self.workspace.environments(),
                    };
                    if let Some(action) = crate::explorer::show_panel(
                        ui,
                        &mut self.explorer_ui,
                        &explorer_ctx,
                        |ui| pin_action = pins::show(ui, pins, active_pin),
                    ) {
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
                    .frame(theme::response_frame(p))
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
                    .default_size(480.0)
                    .min_size(220.0)
                    .max_size(max_width)
                    .frame(theme::response_frame(p))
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
        let buffer_dirty = self.workspace.has_unsaved_changes();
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
        let (errors, warnings) = count_marker_severities(&line_markers);
        let mut problems = EditorProblems {
            errors,
            warnings,
            undefined_variables: 0,
        };
        let mut undefined_lines: Vec<usize> = Vec::new();
        let http_request_ids: Vec<String> = cached_doc
            .as_deref()
            .map(reqdeck_core::http_lang::catalog::named_request_ids)
            .unwrap_or_default();
        let mut hook_edits = Vec::new();
        let variable_inspector = prepared_variables.as_ref().map(|(_, lazy)| lazy);

        egui::CentralPanel::default()
            .frame(theme::editor_frame(p))
            .show(ui, |ui| {
                if modal_open {
                    ui.disable();
                }
                let EditorParts {
                    buffer,
                    script,
                    cached_responses: cached_responses_ref,
                } = self.workspace.editor_parts_mut();
                if let Some(buffer) = buffer {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let is_http = buffer.syntax_kind() == SyntaxKind::Http;
                    let is_js = buffer.syntax_kind() == SyntaxKind::Js;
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
                    if is_http && self.prefs.editor_mode == EditorViewMode::Raw {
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
                        let count;
                        (undefined_lines, count) = undefined_variables(buffer.text(), editor_state);
                        problems.undefined_variables = count;
                    }
                    let folds = (
                        editor_state.can_collapse_all(),
                        editor_state.can_expand_all(),
                    );
                    let raw_target = cached_doc.as_deref().and_then(|doc| {
                        raw_target(doc, parser::cursor_line(buffer.text(), cursor_index))
                    });
                    let paired_blocks = paired_meta
                        .as_deref()
                        .map(|m| m.blocks.as_slice())
                        .unwrap_or(&[]);
                    let paired_request_ids = paired_meta
                        .as_deref()
                        .map(|m| m.request_ids.as_slice())
                        .unwrap_or(&[]);
                    let header_ctx = EditorHeaderCtx {
                        is_http,
                        is_js,
                        buffer_dirty,
                        cached_doc: cached_doc.as_deref(),
                        raw_target,
                        scripts_enabled: self.scripts_enabled,
                        workspace_trusted,
                        has_sidecar,
                        paired_http: paired_http.as_deref(),
                        paired_rerun_label: paired_rerun_label.as_deref(),
                        paired_rerun_index,
                        paired_blocks,
                        paired_request_ids,
                        any_sending,
                        send_all_progress,
                        folds,
                    };
                    let header_out = egui::Frame::new()
                        .inner_margin(egui::Margin {
                            left: theme::EDITOR_PAD_X,
                            right: theme::EDITOR_PAD_X,
                            top: 16,
                            bottom: 12,
                        })
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let out = show_editor_header(
                                ui,
                                &header_ctx,
                                buffer,
                                EditorHeaderState {
                                    cards: &mut self.cards,
                                    prefs: &mut self.prefs,
                                    js_api_ref_filter: &mut self.js_api_ref_filter,
                                    http_syntax_ref_filter: &mut self.http_syntax_ref_filter,
                                },
                                p,
                            );
                            if let Some(error) = &env_names_error {
                                ui.add_space(8.0);
                                ui.colored_label(p.danger, error);
                            }
                            out
                        })
                        .inner;
                    header_action = header_out.action;
                    prefs_dirty = header_out.prefs_changed;
                    block_mutations.extend(header_out.mutations);
                    if is_http && self.prefs.editor_mode == EditorViewMode::Cards {
                        let doc = cached_doc
                            .unwrap_or_else(|| Arc::new(parser::parse_document(buffer.text())));
                        let pinned_blocks = self.state.pinned_indices_for_file(buffer.path());
                        let sending_block = sending_block_ref
                            .as_ref()
                            .filter(|(path, _)| path.as_path() == buffer.path())
                            .map(|(_, idx)| *idx);
                        // Only named requests have hooks of their own.
                        let last_reports: HashMap<&str, &HookReport> = doc
                            .blocks
                            .iter()
                            .filter(|_| script.is_some())
                            .filter_map(|block| {
                                let id = block.request_id.as_deref()?;
                                let report = self.session.script_report_for(&RequestIdentity {
                                    key: ResponseKey {
                                        path: active_path.clone(),
                                        block: BlockKey::Named(id.to_owned()),
                                    },
                                    signature: block_signature(block),
                                })?;
                                Some((id, report))
                            })
                            .collect();
                        let run_mode = if !self.scripts_enabled {
                            ScriptRunMode::Off
                        } else if workspace_trusted {
                            ScriptRunMode::Enabled
                        } else {
                            ScriptRunMode::NotTrusted
                        };
                        let card_ctx = CardShowContext {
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
                            can_create_script: !has_sidecar,
                            raw_word_wrap: self.prefs.editor_word_wrap,
                            scripts: CardScripts {
                                script,
                                run_mode,
                                last_reports: &last_reports,
                            },
                            completion: &mut self.completion_popup,
                        };
                        let card_output = egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(theme::EDITOR_PAD_X, 0))
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                self.cards.show(ui, card_ctx)
                            })
                            .inner;
                        block_mutations.extend(card_output.mutations);
                        hook_edits = card_output.hook_edits;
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
                            Some(CardAction::CreateScript) => {
                                header_action = Some(EditorHeaderAction::CreateSidecar(
                                    buffer.path().to_path_buf(),
                                ));
                            }
                            Some(CardAction::OpenScript(location)) => {
                                header_action = Some(EditorHeaderAction::OpenScript(location));
                            }
                            Some(CardAction::SetRequestId { index, id }) => {
                                header_action =
                                    Some(EditorHeaderAction::SetRequestId { index, id });
                            }
                            Some(CardAction::DiscardScriptEdits) => {
                                header_action = Some(EditorHeaderAction::DiscardScriptEdits);
                            }
                            Some(CardAction::OpenImportCurl) => {
                                self.open_curl_import_dialog();
                            }
                            None => {}
                        }
                    } else {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        theme::hairline(ui, p);
                        ui.painter()
                            .rect_filled(ui.available_rect_before_wrap(), 0.0, p.text_edit);
                        let scroll = if self.prefs.editor_word_wrap {
                            egui::ScrollArea::vertical()
                        } else {
                            egui::ScrollArea::both()
                        };
                        scroll
                            .id_salt((&root, buffer.path()))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.add_space(12.0);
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
                                            hook: None,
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
                                let was_popup_active =
                                    completion_enabled && self.completion_popup.is_active_in(id);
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
                                        && self.completion_popup.is_active_in(id));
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
                                                    current: raw_target.is_some_and(|target| {
                                                        target.index == index
                                                    }),
                                                    enabled: !any_sending,
                                                })
                                            })
                                            .collect()
                                    } else {
                                        Vec::new()
                                    };
                                let active_lines = if is_http
                                    && let Some(target) = raw_target.filter(|t| t.at_cursor)
                                    && let Some(block) = cached_doc
                                        .as_deref()
                                        .and_then(|doc| doc.blocks.get(target.index))
                                {
                                    editor_state.sync_buffer(buffer);
                                    Some(block_content_lines(
                                        buffer.text(),
                                        &editor_state.line_index,
                                        block,
                                    ))
                                } else {
                                    None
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
                                        active_lines,
                                        suppress_completion_keys,
                                        embedded: None,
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
                                        id,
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
        for edit in hook_edits {
            let result = match edit.change {
                HookChange::SetBody(body) => self
                    .workspace
                    .set_hook_body(&edit.id, edit.slot, &body)
                    .map(|_| None),
                HookChange::Create(content) => {
                    self.workspace.create_hook(&edit.id, edit.slot, &content)
                }
            };
            match result {
                Ok(None) => {}
                Ok(Some(warning)) => self.error = Some(warning),
                Err(error) => self.error = Some(format!("{error:#}")),
            }
            ctx.request_repaint();
        }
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
            Some(EditorHeaderAction::SetRequestId { index, id }) => {
                self.set_request_id(index, &id);
                ctx.request_repaint();
            }
            Some(EditorHeaderAction::DiscardScriptEdits) => {
                self.workspace.discard_script_edits();
                self.error = None;
                self.status = "Script reloaded".into();
                ctx.request_repaint();
            }
            Some(EditorHeaderAction::OpenScript(location)) => {
                if self.open_script_at(&location) {
                    self.error = None;
                    self.status = format!("Opened {location}");
                }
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
                card_send_index = Some(index);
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
            Some(EditorHeaderAction::CopyCurl { index, resolve }) => {
                self.copy_request_as_curl(ctx, Some(index), resolve);
            }
            Some(EditorHeaderAction::OpenImportCurl) => {
                self.open_curl_import_dialog();
            }
            Some(EditorHeaderAction::CollapseAllFolds) => {
                if let Some(buffer) = self.workspace.buffer() {
                    let path = buffer.path().to_path_buf();
                    if let Some(editor_state) = self.code_editors.get_mut(&path) {
                        editor_state.collapse_all_folds(buffer.text());
                        ctx.request_repaint();
                    }
                }
            }
            Some(EditorHeaderAction::ExpandAllFolds) => {
                if let Some(buffer) = self.workspace.buffer() {
                    let path = buffer.path().to_path_buf();
                    if let Some(editor_state) = self.code_editors.get_mut(&path) {
                        editor_state.expand_all_folds();
                        ctx.request_repaint();
                    }
                }
            }
            None => {}
        }

        if self.problems != problems {
            self.problems = problems;
            ctx.request_repaint();
        }
        if let Some(jump) = self.problem_jump.take() {
            let lines = match jump {
                ProblemJump::Diagnostic => {
                    let mut lines: Vec<usize> = line_markers.iter().map(|m| m.line).collect();
                    lines.dedup();
                    lines
                }
                ProblemJump::UndefinedVariable => undefined_lines,
            };
            if let Some(buffer) = self.workspace.buffer()
                && let Some(&first) = lines.first()
            {
                let cursor_line = parser::cursor_line(buffer.text(), self.workspace.cursor_index());
                let target_line = lines
                    .iter()
                    .copied()
                    .find(|&line| line > cursor_line)
                    .unwrap_or(first);
                self.pending_raw_jump = Some(super::RawJump {
                    path: buffer.path().to_path_buf(),
                    char_index: reqdeck_core::editor::line_start_char_index(
                        buffer.text(),
                        target_line,
                    ),
                });
                self.focus_editor = true;
                ctx.request_repaint();
            }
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

/// Status bar entries for problems in the open file. Returns the one that was clicked.
fn show_problems(ui: &mut egui::Ui, problems: EditorProblems, p: &Palette) -> Option<ProblemJump> {
    let EditorProblems {
        errors,
        warnings,
        undefined_variables,
    } = problems;
    let mut clicked = None;
    if errors + warnings > 0 {
        let mut parts = Vec::new();
        if errors > 0 {
            parts.push(count_label(errors, "error", "errors"));
        }
        if warnings > 0 {
            parts.push(count_label(warnings, "warning", "warnings"));
        }
        let color = if errors > 0 { p.danger } else { p.warning };
        ui.add_space(8.0);
        theme::status_dot(ui, color);
        if theme::text_link(ui, &parts.join(" · "), 11.0, p.text, p)
            .tip("Go to the next problem", None)
            .clicked()
        {
            clicked = Some(ProblemJump::Diagnostic);
        }
    }
    if undefined_variables > 0 {
        let label = count_label(
            undefined_variables,
            "undefined variable",
            "undefined variables",
        );
        ui.add_space(8.0);
        theme::status_dot(ui, p.danger);
        if theme::text_link(ui, &label, 11.0, p.text, p)
            .tip("Go to the next undefined variable", None)
            .clicked()
        {
            clicked = Some(ProblemJump::UndefinedVariable);
        }
    }
    clicked
}

/// Lines holding undefined `{{variables}}` in the lexed editor buffer, and how many
/// distinct ones there are. Other error spans (malformed syntax, which diagnostics already
/// report, and references to responses that are not cached yet) are left out.
fn undefined_variables(
    text: &str,
    editor_state: &crate::code_editor::state::CodeEditorState,
) -> (Vec<usize>, usize) {
    let mut names = std::collections::BTreeSet::new();
    let mut lines = Vec::new();
    for span in editor_state.cache.spans() {
        if span.kind == TokenKind::MissingVariable
            && let Some(name) = text
                .get(span.range.clone())
                .and_then(|span| span.strip_prefix("{{")?.strip_suffix("}}"))
                .map(str::trim)
            && !name.is_empty()
            && reqdeck_core::env::parse_process_env_ref(name).is_ok()
            && matches!(ResponseRef::parse(name), Ok(None))
        {
            names.insert(name);
            lines.push(editor_state.line_index.byte_to_line(span.range.start));
        }
    }
    lines.dedup();
    (lines, names.len())
}

/// Logical lines of `block`, without the blank lines that separate it from the next one.
fn block_content_lines(
    text: &str,
    line_index: &reqdeck_core::code_editor::LineIndex,
    block: &parser::RequestBlock,
) -> std::ops::Range<usize> {
    let start = block.lines.start;
    let mut end = block.lines.end.min(line_index.line_count());
    while end > start + 1
        && text[line_index.line_content_range(text, end - 1)]
            .trim()
            .is_empty()
    {
        end -= 1;
    }
    start..end
}

enum EditorHeaderAction {
    OpenFile(PathBuf),
    OpenScript(ScriptLocation),
    /// Drop unsaved edits to the paired script and read it from disk again.
    DiscardScriptEdits,
    SetRequestId {
        index: usize,
        id: String,
    },
    CreateSidecar(PathBuf),
    /// Re-run the paired request of the open `.http.js` file.
    SendCurrent,
    SendBlock(usize),
    SendAll,
    CancelSend,
    SendPairedBlock(PathBuf, usize),
    InsertSnippet(SnippetInsertion),
    CopyCurl {
        index: usize,
        resolve: bool,
    },
    OpenImportCurl,
    CollapseAllFolds,
    ExpandAllFolds,
}

/// What the `N errors` / `N undefined variables` entries in the status bar report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct EditorProblems {
    pub errors: usize,
    pub warnings: usize,
    pub undefined_variables: usize,
}

/// Status bar entry the user clicked to visit the next matching line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProblemJump {
    Diagnostic,
    UndefinedVariable,
}

/// Request that Raw mode's `Send` targets.
#[derive(Clone, Copy)]
struct RawTarget {
    index: usize,
    /// Whether the cursor is inside this request, as opposed to it merely being the nearest.
    at_cursor: bool,
}

/// The request under the cursor, or the nearest one when the cursor sits outside every block.
fn raw_target(doc: &parser::Document, line: usize) -> Option<RawTarget> {
    if let Some(index) = doc.blocks.iter().position(|b| b.lines.contains(&line)) {
        return Some(RawTarget {
            index,
            at_cursor: true,
        });
    }
    let next = doc.blocks.iter().position(|b| b.lines.start > line);
    next.or_else(|| doc.blocks.len().checked_sub(1))
        .map(|index| RawTarget {
            index,
            at_cursor: false,
        })
}

struct EditorHeaderCtx<'a> {
    is_http: bool,
    is_js: bool,
    buffer_dirty: bool,
    cached_doc: Option<&'a parser::Document>,
    raw_target: Option<RawTarget>,
    scripts_enabled: bool,
    workspace_trusted: bool,
    has_sidecar: bool,
    paired_http: Option<&'a Path>,
    paired_rerun_label: Option<&'a str>,
    paired_rerun_index: Option<usize>,
    paired_blocks: &'a [PairedRequestSummary],
    paired_request_ids: &'a [String],
    any_sending: bool,
    send_all_progress: Option<(usize, usize)>,
    /// `(can_collapse, can_expand)` for the open code editor.
    folds: (bool, bool),
}

#[derive(Default)]
struct EditorHeaderOutput {
    action: Option<EditorHeaderAction>,
    prefs_changed: bool,
    mutations: Vec<BlockMutation>,
}

fn count_label(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

/// Short link next to the file name that explains the paired script and opens it.
struct ScriptLink {
    label: String,
    color: egui::Color32,
    tip: String,
    action: EditorHeaderAction,
}

fn script_link(ctx: &EditorHeaderCtx<'_>, buffer_path: &Path, p: &Palette) -> Option<ScriptLink> {
    if ctx.is_http {
        if !ctx.has_sidecar {
            return None;
        }
        let sidecar = discover::sidecar_path(buffer_path);
        let name = sidecar
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let (label, color, tip) = if !ctx.scripts_enabled {
            (
                "Script off",
                p.weak,
                format!("Open {name}. Scripts are turned off in the main menu."),
            )
        } else if ctx.workspace_trusted {
            ("Script on", p.accent, format!("Open {name}"))
        } else {
            (
                "Script not trusted",
                p.warning,
                format!("Open {name}. You are asked to trust it on the next send."),
            )
        };
        return Some(ScriptLink {
            label: label.to_owned(),
            color,
            tip,
            action: EditorHeaderAction::OpenFile(sidecar),
        });
    }
    ctx.paired_http.map(|http_path| ScriptLink {
        label: format!(
            "← {}",
            http_path.file_name().unwrap_or_default().to_string_lossy()
        ),
        color: p.accent,
        tip: format!(
            "Back to {}",
            reqdeck_core::fs_safe::format_posix_path(http_path)
        ),
        action: EditorHeaderAction::OpenFile(http_path.to_path_buf()),
    })
}

struct EditorHeaderState<'a> {
    cards: &'a mut CardViewState,
    prefs: &'a mut UiPreferences,
    js_api_ref_filter: &'a mut String,
    http_syntax_ref_filter: &'a mut String,
}

fn show_editor_header(
    ui: &mut egui::Ui,
    ctx: &EditorHeaderCtx<'_>,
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
    let mut out = EditorHeaderOutput::default();

    // Row 1: file name and script state, with the Cards | Raw toggle on the right.
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ctx.is_http {
                show_mode_toggle(ui, buffer, cards, prefs, &mut out, p);
            } else if !ctx.is_js {
                show_editor_menu(ui, ctx, buffer.path(), prefs, &mut out, p);
            }
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                show_file_identity(ui, ctx, buffer.path(), &mut out, p);
            });
        });
    });

    // Row 2: actions for the code editor. Cards view renders its own.
    if ctx.is_js || (ctx.is_http && prefs.editor_mode == EditorViewMode::Raw) {
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.set_min_height(theme::CONTROL_HEIGHT);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                show_editor_menu(ui, ctx, buffer.path(), prefs, &mut out, p);
                let insertion = if ctx.is_js {
                    js_snippets::show_insert_button(
                        ui,
                        buffer.text(),
                        ctx.paired_request_ids,
                        js_api_ref_filter,
                        p,
                    )
                } else {
                    http_snippets::show_insert_button(ui, ctx.cached_doc, http_syntax_ref_filter, p)
                };
                if let Some(insertion) = insertion {
                    out.action = Some(EditorHeaderAction::InsertSnippet(insertion));
                }
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    if ctx.is_js {
                        show_rerun_controls(ui, ctx, &mut out, p);
                    } else {
                        show_raw_send(ui, ctx, &mut out, p);
                    }
                });
            });
        });
    }
    out
}

fn show_mode_toggle(
    ui: &mut egui::Ui,
    buffer: &mut EditorBuffer,
    cards: &mut CardViewState,
    prefs: &mut UiPreferences,
    out: &mut EditorHeaderOutput,
    p: &Palette,
) {
    let prev_mode = prefs.editor_mode;
    let (cards_resp, raw_resp) = theme::segmented_toggle(
        ui,
        ("Cards", prev_mode == EditorViewMode::Cards),
        ("Raw", prev_mode == EditorViewMode::Raw),
        p,
    );
    if cards_resp.tip("Edit requests as cards", None).clicked() {
        prefs.editor_mode = EditorViewMode::Cards;
        cards.exit_raw_fallback(buffer.path());
    } else if raw_resp.tip("Edit the file as text", None).clicked() {
        prefs.editor_mode = EditorViewMode::Raw;
    }
    if prefs.editor_mode == prev_mode {
        return;
    }
    out.prefs_changed = true;
    if prefs.editor_mode == EditorViewMode::Raw
        && let Some(index) = buffer.edit_text_if_changed(|path, text| {
            let renamed = cards.commit_active_rename(path, text);
            let changed = renamed.is_some();
            (renamed, changed)
        })
    {
        out.mutations.push(BlockMutation::Renamed { index });
    }
    ui.ctx().request_repaint();
}

fn show_file_identity(
    ui: &mut egui::Ui,
    ctx: &EditorHeaderCtx<'_>,
    path: &Path,
    out: &mut EditorHeaderOutput,
    p: &Palette,
) {
    ui.spacing_mut().item_spacing.x = 12.0;
    let link = script_link(ctx, path, p);
    let small = egui::FontId::proportional(11.0);
    let link_w = link.as_ref().map_or(0.0, |link| {
        12.0 + theme::text_size(ui, &link.label, &small).x
    });
    let dirty_w = if ctx.buffer_dirty { 20.0 } else { 0.0 };
    // The script state gives way first, so a narrow pane still names the file.
    let available = ui.available_width();
    let show_link = available - link_w - dirty_w >= 72.0;
    let name_max_w = (available - dirty_w - if show_link { link_w } else { 0.0 }).max(24.0);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = theme::galley_truncated(
        ui,
        &name,
        name_max_w,
        &egui::FontId::proportional(15.0),
        p.text,
    );
    ui.add(egui::Label::new(name).selectable(false))
        .tip(reqdeck_core::fs_safe::format_posix_path(path), None);
    if ctx.buffer_dirty {
        let dot = theme::status_dot(ui, p.warning);
        dot.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, "Modified"));
        dot.tip(
            "Unsaved. Saves when you send, switch files, or close.",
            None,
        );
    }
    if show_link
        && let Some(link) = link
        && theme::text_link(ui, &link.label, 11.0, link.color, p)
            .tip(link.tip, None)
            .clicked()
    {
        out.action = Some(link.action);
    }
}

/// `Send` for the request under the cursor and its name, or `Cancel` while sending all.
fn show_raw_send(
    ui: &mut egui::Ui,
    ctx: &EditorHeaderCtx<'_>,
    out: &mut EditorHeaderOutput,
    p: &Palette,
) {
    if let Some((current, total)) = ctx.send_all_progress {
        let label = format!("Cancel ({current}/{total})");
        if theme::text_button(ui, &label, ButtonTone::Primary, false, true, p)
            .tip("Stop sending", None)
            .clicked()
        {
            out.action = Some(EditorHeaderAction::CancelSend);
        }
    } else {
        let enabled = ctx.raw_target.is_some() && !ctx.any_sending;
        let shortcut = theme::shortcut_label("Enter");
        let shortcut = ctx
            .raw_target
            .is_some_and(|target| target.at_cursor)
            .then_some(shortcut.as_str());
        if theme::text_button(ui, "Send", ButtonTone::Primary, false, enabled, p)
            .tip("Send this request", shortcut)
            .clicked()
            && let Some(target) = ctx.raw_target
        {
            out.action = Some(EditorHeaderAction::SendBlock(target.index));
        }
    }
    let block = ctx
        .raw_target
        .and_then(|target| ctx.cached_doc?.blocks.get(target.index));
    let name = block.map_or("No requests in this file", |block| block.name.as_str());
    ui.add(
        egui::Label::new(egui::RichText::new(name).color(p.weak))
            .selectable(false)
            .truncate(),
    );
}

/// `Re-run` for the request paired with the open script, with a picker when there are several.
fn show_rerun_controls(
    ui: &mut egui::Ui,
    ctx: &EditorHeaderCtx<'_>,
    out: &mut EditorHeaderOutput,
    p: &Palette,
) {
    let (Some(http_path), Some(name)) = (ctx.paired_http, ctx.paired_rerun_label) else {
        ui.label(egui::RichText::new("No paired .http file").color(p.weak));
        return;
    };
    if theme::text_button_accessible(
        ui,
        "Re-run",
        &format!("Re-run {name}"),
        ButtonTone::Primary,
        false,
        !ctx.any_sending,
        p,
    )
    .tip(
        "Save the script and send this request",
        Some(&theme::shortcut_label("Enter")),
    )
    .clicked()
    {
        out.action = Some(EditorHeaderAction::SendCurrent);
    }

    if ctx.paired_blocks.len() < 2 {
        ui.add(
            egui::Label::new(egui::RichText::new(name).color(p.weak))
                .selectable(false)
                .truncate(),
        );
        return;
    }
    ui.spacing_mut().item_spacing.x = 4.0;
    let picker_id = egui::Id::unique("reqdeck_rerun_request_picker");
    let picker_open = egui::Popup::is_id_open(ui.ctx(), picker_id);
    let picker = theme::picker_button(
        ui,
        name,
        "Choose request to re-run",
        picker_open,
        !ctx.any_sending,
        p,
    )
    .tip("Choose which request to run", None);
    egui::Popup::menu(&picker)
        .id(picker_id)
        .align(egui::RectAlign::BOTTOM_START)
        .gap(6.0)
        .width(280.0)
        .frame(theme::dropdown_frame(p))
        .show(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for block in ctx.paired_blocks {
                        let mut label = match &block.method {
                            Some(method) => format!("{method} {}", block.name),
                            None => block.name.clone(),
                        };
                        if let Some(id) = &block.request_id {
                            label.push_str(&format!(" (#{id})"));
                        }
                        let selected = ctx.paired_rerun_index == Some(block.index);
                        if theme::dropdown_check_item(ui, &label, selected, p).clicked() {
                            out.action = Some(EditorHeaderAction::SendPairedBlock(
                                http_path.to_path_buf(),
                                block.index,
                            ));
                            ui.close();
                        }
                    }
                });
        });
}

/// `⋯` menu of the code editor: sending all requests, cURL, the paired script, and view options.
fn show_editor_menu(
    ui: &mut egui::Ui,
    ctx: &EditorHeaderCtx<'_>,
    path: &Path,
    prefs: &mut UiPreferences,
    out: &mut EditorHeaderOutput,
    p: &Palette,
) {
    let popup_id = egui::Id::unique("reqdeck_editor_menu");
    theme::more_menu(ui, popup_id, "More editor actions", false, p, |ui| {
        let mut item =
            |ui: &mut egui::Ui, label: &str, enabled: bool, tip: Option<&str>, action| {
                let mut response = theme::dropdown_item(ui, label, None, enabled, p);
                if let Some(tip) = tip {
                    response = response.tip(tip, None);
                }
                if response.clicked() {
                    out.action = Some(action);
                    ui.close();
                }
            };
        if ctx.is_http {
            let count = ctx.cached_doc.map_or(0, |doc| doc.blocks.len());
            let label = if count > 1 {
                format!("Send all {count} requests")
            } else {
                "Send all requests".to_owned()
            };
            item(
                ui,
                &label,
                count > 1 && !ctx.any_sending,
                Some("Send every request in order, stopping at the first failure"),
                EditorHeaderAction::SendAll,
            );
            theme::dropdown_divider(ui, p);
            let index = ctx.raw_target.map_or(0, |target| target.index);
            let can_copy = ctx
                .cached_doc
                .and_then(|doc| doc.blocks.get(index))
                .is_some_and(|block| block.request.is_ok());
            item(
                ui,
                "Copy as cURL",
                can_copy,
                Some("Keep {{variables}} as written"),
                EditorHeaderAction::CopyCurl {
                    index,
                    resolve: false,
                },
            );
            item(
                ui,
                "Copy as cURL with values",
                can_copy,
                Some("Fill in variables. The result may contain secrets."),
                EditorHeaderAction::CopyCurl {
                    index,
                    resolve: true,
                },
            );
            item(
                ui,
                "Import cURL…",
                true,
                Some("Paste a cURL command as a request"),
                EditorHeaderAction::OpenImportCurl,
            );
            if !ctx.has_sidecar {
                theme::dropdown_divider(ui, p);
                item(
                    ui,
                    "Create script…",
                    true,
                    Some("Add a paired .http.js file with hooks and checks"),
                    EditorHeaderAction::CreateSidecar(path.to_path_buf()),
                );
            }
            theme::dropdown_divider(ui, p);
        }
        if ctx.is_http {
            let (can_collapse, can_expand) = ctx.folds;
            item(
                ui,
                "Fold all",
                can_collapse,
                None,
                EditorHeaderAction::CollapseAllFolds,
            );
            item(
                ui,
                "Unfold all",
                can_expand,
                None,
                EditorHeaderAction::ExpandAllFolds,
            );
        }
        if theme::dropdown_check_item(ui, "Wrap lines", prefs.editor_word_wrap, p).clicked() {
            prefs.editor_word_wrap = !prefs.editor_word_wrap;
            out.prefs_changed = true;
            ui.close();
        }
    });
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
