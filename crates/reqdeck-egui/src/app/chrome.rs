use super::{
    ReqDeckApp,
    modals::{ActiveModal, OpenPathModal},
};
use crate::{
    explorer::{ExplorerContext, ExplorerUiAction},
    import_dialog::ImportDialog,
    pins,
    postman_import_dialog::PostmanImportDialog,
    response::{ResponseAction, SplitDirection},
    theme::{self, Palette, Tip as _},
    toolbar::{self, ScriptVarRow, SidebarWorkspaceContext, ToolbarAction, ToolbarContext},
};
use eframe::egui;
use reqdeck_core::{
    editor::{EditorBuffer, SyntaxKind},
    env,
};
use std::path::{Path, PathBuf};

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
                    folder_picker_busy: self.folder_picker.is_active(),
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
                let env_before = self.workspace.selected_environment().map(Path::to_path_buf);
                self.workspace.clear_script_vars();
                let cleared = self
                    .sync_session_after_workspace_change(session_gen_before, env_before.as_deref());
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
                            if self.folder_picker.is_active() {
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
                        folder_picker_busy: self.folder_picker.is_active(),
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
        let env_before = self.workspace.selected_environment().map(Path::to_path_buf);
        let clearing = selected_environment.is_none();
        let result = self.workspace.set_environment(selected_environment);
        let session_changed = result.is_ok()
            && self.sync_session_after_workspace_change(session_gen_before, env_before.as_deref());
        if result.is_ok() {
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

fn count_label(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}
