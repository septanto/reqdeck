use super::{
    RawJump, ReqDeckApp,
    chrome::{EditorProblems, ProblemJump},
    editor_header::{EditorHeaderAction, EditorHeaderCtx, EditorHeaderState, show_editor_header},
    request_session::RequestSession,
    response_cache::{BlockKey, RequestIdentity, ResponseKey, block_signature},
};
use crate::{
    cards::{
        BlockMutation, CardAction, CardScripts, CardShowContext, CardViewState, EditorViewMode,
        HookChange, HookEdit, ScriptRunMode,
    },
    code_editor::{EditorLineMarker, state::CodeEditorState},
    completion_popup::{CompletionPopupState, CompletionProvider},
    editor_snippets,
    theme::{self, Palette},
    variable_tooltip::LazyVariables,
};
use eframe::egui;
use reqdeck_core::{
    editor::{EditorBuffer, SyntaxKind},
    parser,
    response_ref::ResponseCache,
    script::{
        HookReport,
        paired::{PairedScript, PairedScriptError},
    },
    state::StateStore,
    workspace::EditorParts,
};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
};

struct CardsEditorInput<'a> {
    root: Option<&'a Path>,
    active_path: &'a Path,
    cached_doc: Option<Arc<parser::Document>>,
    known_vars: Option<&'a BTreeSet<String>>,
    known_rev: u64,
    variable_inspector: Option<&'a LazyVariables<'a>>,
    cached_keys: &'a BTreeSet<(PathBuf, String)>,
    responses_rev: u64,
    any_sending: bool,
    sending_block_ref: Option<&'a (PathBuf, usize)>,
    has_sidecar: bool,
    scripts_enabled: bool,
    workspace_trusted: bool,
    word_wrap: bool,
    script: Option<Result<&'a PairedScript, &'a PairedScriptError>>,
}

struct CardsEditorMutable<'a> {
    cards: &'a mut CardViewState,
    state: &'a mut StateStore,
    session: &'a RequestSession,
    completion_popup: &'a mut CompletionPopupState,
    buffer: &'a mut EditorBuffer,
    editor_state: &'a mut CodeEditorState,
    cursor_index: &'a mut usize,
    focus_editor: &'a mut bool,
}

#[derive(Default)]
struct CardsEditorOutput {
    card_send_index: Option<usize>,
    header_action: Option<EditorHeaderAction>,
    pin_toggled: Option<bool>,
    mutations: Vec<BlockMutation>,
    hook_edits: Vec<HookEdit>,
    pending_request_id: Option<(usize, String)>,
}

fn show_cards_editor(
    ui: &mut egui::Ui,
    input: CardsEditorInput<'_>,
    mut_state: CardsEditorMutable<'_>,
) -> CardsEditorOutput {
    let CardsEditorMutable {
        cards,
        state,
        session,
        completion_popup,
        buffer,
        editor_state,
        cursor_index,
        focus_editor,
    } = mut_state;
    let doc = input
        .cached_doc
        .unwrap_or_else(|| Arc::new(parser::parse_document(buffer.text())));
    let pinned_blocks = state.pinned_indices_for_file(buffer.path());
    let sending_block = input
        .sending_block_ref
        .filter(|(path, _)| path.as_path() == buffer.path())
        .map(|(_, idx)| *idx);
    // Only named requests have hooks of their own.
    let last_reports: HashMap<&str, &HookReport> = doc
        .blocks
        .iter()
        .filter(|_| input.script.is_some())
        .filter_map(|block| {
            let id = block.request_id.as_deref()?;
            let report = session.script_report_for(&RequestIdentity {
                key: ResponseKey {
                    path: input.active_path.to_path_buf(),
                    block: BlockKey::Named(id.to_owned()),
                },
                signature: block_signature(block),
            })?;
            Some((id, report))
        })
        .collect();
    let run_mode = if !input.scripts_enabled {
        ScriptRunMode::Off
    } else if input.workspace_trusted {
        ScriptRunMode::Enabled
    } else {
        ScriptRunMode::NotTrusted
    };
    let card_ctx = CardShowContext {
        root: input.root,
        buffer,
        doc: &doc,
        raw_editor: editor_state,
        known: input.known_vars,
        known_rev: input.known_rev,
        variables: input.variable_inspector,
        cached_responses: input.cached_keys,
        responses_rev: input.responses_rev,
        cursor_index,
        focus_editor,
        any_sending: input.any_sending,
        sending_block,
        pinned_blocks: &pinned_blocks,
        can_create_script: !input.has_sidecar,
        raw_word_wrap: input.word_wrap,
        scripts: CardScripts {
            script: input.script,
            run_mode,
            last_reports: &last_reports,
        },
        completion: completion_popup,
    };
    let card_output = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(theme::EDITOR_PAD_X, 0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            cards.show(ui, card_ctx)
        })
        .inner;

    let mut out = CardsEditorOutput {
        mutations: card_output.mutations,
        hook_edits: card_output.hook_edits,
        pending_request_id: card_output.set_request_id,
        ..CardsEditorOutput::default()
    };
    match card_output.action {
        Some(CardAction::Send(index)) => {
            out.card_send_index = Some(index);
        }
        Some(CardAction::TogglePin(index)) => {
            if let Some(block) = doc.blocks.get(index) {
                out.pin_toggled = Some(state.toggle(buffer.path(), index, block));
            }
        }
        Some(CardAction::CopyCurl { index, resolve }) => {
            out.header_action = Some(EditorHeaderAction::CopyCurl { index, resolve });
        }
        Some(CardAction::CreateScript) => {
            out.header_action = Some(EditorHeaderAction::CreateSidecar(
                buffer.path().to_path_buf(),
            ));
        }
        Some(CardAction::OpenScript(location)) => {
            out.header_action = Some(EditorHeaderAction::OpenScript(location));
        }
        Some(CardAction::DiscardScriptEdits) => {
            out.header_action = Some(EditorHeaderAction::DiscardScriptEdits);
        }
        Some(CardAction::OpenImportCurl) => {
            out.header_action = Some(EditorHeaderAction::OpenImportCurl);
        }
        None => {}
    }
    out
}

struct RawEditorInput<'a> {
    root: Option<&'a PathBuf>,
    active_path: &'a Path,
    is_http: bool,
    is_js: bool,
    modal_open: bool,
    word_wrap: bool,
    cached_doc: Option<&'a parser::Document>,
    raw_target: Option<parser::RawTarget>,
    paired_request_ids: &'a [String],
    http_request_ids: &'a [String],
    workspace_files: &'a [PathBuf],
    known_vars: Option<&'a BTreeSet<String>>,
    known_rev: u64,
    cached_keys: &'a BTreeSet<(PathBuf, String)>,
    responses_rev: u64,
    cached_responses: &'a ResponseCache,
    variable_inspector: Option<&'a LazyVariables<'a>>,
    line_markers: &'a [EditorLineMarker],
    sending_block_ref: Option<&'a (PathBuf, usize)>,
    any_sending: bool,
}

struct RawEditorMutable<'a> {
    buffer: &'a mut EditorBuffer,
    editor_state: &'a mut CodeEditorState,
    completion_popup: &'a mut CompletionPopupState,
    pending_raw_jump: &'a mut Option<RawJump>,
    focus_editor: &'a mut bool,
    cursor_index: &'a mut usize,
}

fn show_raw_editor(
    ui: &mut egui::Ui,
    input: RawEditorInput<'_>,
    mut_state: RawEditorMutable<'_>,
    p: &Palette,
) -> Option<usize> {
    let RawEditorMutable {
        buffer,
        editor_state,
        completion_popup,
        pending_raw_jump,
        focus_editor,
        cursor_index,
    } = mut_state;

    let mut clicked_send_index = None;
    ui.spacing_mut().item_spacing.y = 0.0;
    theme::hairline(ui, p);
    ui.painter()
        .rect_filled(ui.available_rect_before_wrap(), 0.0, p.text_edit);
    let scroll = if input.word_wrap {
        egui::ScrollArea::vertical()
    } else {
        egui::ScrollArea::both()
    };
    scroll
        .id_salt((input.root, buffer.path()))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(12.0);
            let id = egui::Id::unique((input.root, buffer.path()));
            let raw_jump = pending_raw_jump
                .as_ref()
                .filter(|jump| jump.path.as_path() == buffer.path())
                .map(|jump| jump.char_index);
            if let Some(jump_char) = raw_jump {
                let start_byte =
                    reqdeck_core::code_editor::char_index_to_byte(buffer.text(), jump_char);
                editor_state.jump_to(
                    buffer,
                    start_byte,
                    None,
                    crate::code_editor::state::ScrollRequest::Center,
                );
                editor_state.request_focus = true;
                *pending_raw_jump = None;
                *focus_editor = false;
            } else if *focus_editor {
                editor_state.request_focus = true;
                *focus_editor = false;
            }
            let completion_provider = if input.is_js {
                Some(CompletionProvider::Js(
                    reqdeck_core::script::complete::CompletionContext {
                        paired_request_ids: input.paired_request_ids,
                        known_vars: input.known_vars,
                        hook: None,
                    },
                ))
            } else if input.is_http {
                Some(CompletionProvider::Http(
                    reqdeck_core::http_lang::complete::HttpCompletionContext {
                        current_file: input.active_path,
                        known_vars: input.known_vars,
                        request_ids: input.http_request_ids,
                        cached_responses: Some(input.cached_responses),
                        workspace_files: input.workspace_files,
                    },
                ))
            } else {
                None
            };
            let completion_enabled = completion_provider.is_some() && !input.modal_open;
            let was_popup_active = completion_enabled && completion_popup.is_active_in(id);
            if let Some(provider) = completion_provider
                && !input.modal_open
            {
                completion_popup.handle_keys_before_editor(
                    ui.ctx(),
                    id,
                    buffer,
                    editor_state,
                    provider,
                );
            }
            let suppress_completion_keys =
                was_popup_active || (completion_enabled && completion_popup.is_active_in(id));
            let gutter_actions: Vec<crate::code_editor::EditorGutterAction> = if input.is_http
                && let Some(doc) = input.cached_doc
            {
                editor_state.sync_buffer(buffer);
                doc.blocks
                    .iter()
                    .enumerate()
                    .filter_map(|(index, block)| {
                        block.layout.as_ref()?;
                        let line = editor_state
                            .line_index
                            .byte_to_line(block.navigation_byte(buffer.text()));
                        let active = input
                            .sending_block_ref
                            .is_some_and(|(p, idx)| p.as_path() == buffer.path() && *idx == index);
                        Some(crate::code_editor::EditorGutterAction {
                            line,
                            index,
                            tooltip: format!("Send: {}", block.name),
                            active,
                            current: input.raw_target.is_some_and(|target| target.index == index),
                            enabled: !input.any_sending,
                        })
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let active_lines = if input.is_http
                && let Some(target) = input.raw_target.filter(|t| t.at_cursor)
                && let Some(block) = input
                    .cached_doc
                    .and_then(|doc| doc.blocks.get(target.index))
            {
                editor_state.sync_buffer(buffer);
                Some(parser::block_content_lines(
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
                    highlight: crate::code_editor::EditorHighlightContext {
                        known: input.known_vars,
                        known_rev: Some(input.known_rev),
                        cached_responses: Some(input.cached_keys),
                        responses_rev: Some(input.responses_rev),
                        word_wrap: input.word_wrap,
                    },
                    variables: input.variable_inspector,
                    line_markers: input.line_markers,
                    gutter_actions: &gutter_actions,
                    active_lines,
                    suppress_completion_keys,
                    embedded: None,
                },
            );
            if let Some(index) = output.clicked_gutter_action {
                clicked_send_index = Some(index);
            }
            if let Some(provider) = completion_provider
                && !input.modal_open
            {
                completion_popup.update_after_editor(buffer, editor_state, &output, provider);
                completion_popup.show_popup(ui.ctx(), id, output.caret_rect, buffer, editor_state);
            } else {
                completion_popup.close();
            }
            *cursor_index = editor_state.head_char_index(buffer);
        });
    clicked_send_index
}

impl ReqDeckApp {
    pub(super) fn show_editor_panel(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        modal_open: bool,
        p: &Palette,
    ) -> Option<usize> {
        let root = self.workspace.root().map(Path::to_path_buf);
        let (known_vars, known_rev) = self.caches.cached_known_variables(&self.workspace);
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
                    reqdeck_core::code_editor::collect_script_line_markers(
                        b.path(),
                        buffer_dirty,
                        &script_diagnostics,
                        self.session.response.script_report(),
                    )
                })
                .unwrap_or_default(),
            Some(SyntaxKind::Http) if http_in_raw_mode => {
                reqdeck_core::code_editor::collect_line_markers(&http_diagnostics)
            }
            _ => Vec::new(),
        };
        let (errors, warnings) = reqdeck_core::code_editor::count_marker_severities(&line_markers);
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
        let mut pending_request_id: Option<(usize, String)> = None;

        egui::CentralPanel::default()
            .frame(theme::editor_frame(p))
            .show(ui, |ui| {
                if modal_open {
                    ui.disable();
                }
                let EditorParts {
                    root: ws_root,
                    selected_environment,
                    env_names_revision,
                    script_vars,
                    buffer,
                    script,
                    cached_responses: cached_responses_ref,
                } = self.workspace.editor_parts_mut();
                if let Some(buffer) = buffer {
                    let prepared_variables = self.caches.prepare_variables(
                        ws_root,
                        selected_environment,
                        env_names_revision,
                        script_vars.as_values_ref(),
                        Some(buffer),
                    );
                    let variable_inspector = prepared_variables.as_ref().map(|(_, lazy)| lazy);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let is_http = buffer.syntax_kind() == SyntaxKind::Http;
                    let is_js = buffer.syntax_kind() == SyntaxKind::Js;
                    let active_path = buffer.path().to_path_buf();
                    let editor_state = self.code_editors.entry(active_path.clone()).or_default();
                    if is_http && self.prefs.editor_mode == EditorViewMode::Raw {
                        crate::code_editor::sync_folds(
                            buffer,
                            editor_state,
                            crate::code_editor::EditorHighlightContext {
                                known: known_vars.as_deref(),
                                known_rev: Some(known_rev),
                                cached_responses: Some(&cached_keys),
                                responses_rev: Some(responses_rev),
                                word_wrap: self.prefs.editor_word_wrap,
                            },
                        );
                        let count;
                        (undefined_lines, count) = reqdeck_core::http_lang::undefined_variables(
                            buffer.text(),
                            editor_state.cache.spans(),
                            &editor_state.line_index,
                        );
                        problems.undefined_variables = count;
                    }
                    let folds = (
                        editor_state.can_collapse_all(),
                        editor_state.can_expand_all(),
                    );
                    let cursor_line = parser::cursor_line(buffer.text(), cursor_index);
                    let raw_target = cached_doc
                        .as_deref()
                        .and_then(|doc| parser::raw_target(doc, cursor_line));
                    let raw_nav = cached_doc.as_deref().map_or((None, None), |doc| {
                        parser::raw_navigation_targets(doc, cursor_line)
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
                        raw_nav,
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
                        let out = show_cards_editor(
                            ui,
                            CardsEditorInput {
                                root: root.as_deref(),
                                active_path: &active_path,
                                cached_doc,
                                known_vars: known_vars.as_deref(),
                                known_rev,
                                variable_inspector,
                                cached_keys: &cached_keys,
                                responses_rev,
                                any_sending,
                                sending_block_ref: sending_block_ref.as_ref(),
                                has_sidecar,
                                scripts_enabled: self.scripts_enabled,
                                workspace_trusted,
                                word_wrap: self.prefs.editor_word_wrap,
                                script,
                            },
                            CardsEditorMutable {
                                cards: &mut self.cards,
                                state: &mut self.state,
                                session: &self.session,
                                completion_popup: &mut self.completion_popup,
                                buffer,
                                editor_state,
                                cursor_index: &mut cursor_index,
                                focus_editor: &mut self.focus_editor,
                            },
                        );
                        if out.card_send_index.is_some() {
                            card_send_index = out.card_send_index;
                        }
                        if out.header_action.is_some() {
                            header_action = out.header_action;
                        }
                        pin_toggled = out.pin_toggled;
                        block_mutations.extend(out.mutations);
                        hook_edits = out.hook_edits;
                        pending_request_id = out.pending_request_id;
                    } else {
                        let raw_send = show_raw_editor(
                            ui,
                            RawEditorInput {
                                root: root.as_ref(),
                                active_path: &active_path,
                                is_http,
                                is_js,
                                modal_open,
                                word_wrap: self.prefs.editor_word_wrap,
                                cached_doc: cached_doc.as_deref(),
                                raw_target,
                                paired_request_ids,
                                http_request_ids: &http_request_ids,
                                workspace_files: &workspace_files,
                                known_vars: known_vars.as_deref(),
                                known_rev,
                                cached_keys: &cached_keys,
                                responses_rev,
                                cached_responses: cached_responses_ref,
                                variable_inspector,
                                line_markers: &line_markers,
                                sending_block_ref: sending_block_ref.as_ref(),
                                any_sending,
                            },
                            RawEditorMutable {
                                buffer,
                                editor_state,
                                completion_popup: &mut self.completion_popup,
                                pending_raw_jump: &mut self.pending_raw_jump,
                                focus_editor: &mut self.focus_editor,
                                cursor_index: &mut cursor_index,
                            },
                            p,
                        );
                        if raw_send.is_some() {
                            card_send_index = raw_send;
                        }
                    }
                    if let Some((key, lazy)) = prepared_variables {
                        self.caches.finish_variables(key, lazy);
                    }
                } else {
                    show_welcome_state(ui, p);
                }
            });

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
        if let Some((index, id)) = pending_request_id {
            self.set_request_id(index, &id);
            ctx.request_repaint();
        }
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

        if let Some(action) = header_action {
            self.handle_editor_header_action(ctx, action, cursor_index, &mut card_send_index);
        }

        if self.problems != problems {
            self.problems = problems;
            ctx.request_repaint();
        }
        if let Some(jump) = self.problem_jump.take() {
            self.apply_problem_jump(ctx, jump, &line_markers, undefined_lines);
        }

        card_send_index
    }

    fn handle_editor_header_action(
        &mut self,
        ctx: &egui::Context,
        action: EditorHeaderAction,
        cursor_index: usize,
        card_send_index: &mut Option<usize>,
    ) {
        match action {
            EditorHeaderAction::OpenFile(path) => {
                let res = self.open_file(&path);
                self.report(res, "File opened · previous buffer saved");
                ctx.request_repaint();
            }
            EditorHeaderAction::DiscardScriptEdits => {
                self.workspace.discard_script_edits();
                self.error = None;
                self.status = "Script reloaded".into();
                ctx.request_repaint();
            }
            EditorHeaderAction::OpenScript(location) => {
                if self.open_script_at(&location) {
                    self.error = None;
                    self.status = format!("Opened {location}");
                }
                ctx.request_repaint();
            }
            EditorHeaderAction::CreateSidecar(http_path) => {
                let preserved_identity = self.session.response_identity.clone();
                self.reconcile_active_buffer();
                match self.workspace.create_sidecar_for_http(&http_path) {
                    Ok((sidecar, warning)) => {
                        self.on_active_file_changed(&sidecar, true);
                        self.session.response_identity = preserved_identity;
                        self.status = format!("Created {}", sidecar.display());
                        self.error = warning;
                        self.flush_state();
                    }
                    Err(error) => self.error = Some(format!("{error:#}")),
                }
                ctx.request_repaint();
            }
            EditorHeaderAction::SendCurrent => {
                self.start_request(ctx, None);
            }
            EditorHeaderAction::SendBlock(index) => {
                *card_send_index = Some(index);
            }
            EditorHeaderAction::JumpToBlock(index) => {
                self.jump_to_raw_block(ctx, index);
            }
            EditorHeaderAction::SendAll => {
                self.start_send_all(ctx);
            }
            EditorHeaderAction::CancelSend => {
                self.cancel_in_flight();
                ctx.request_repaint();
            }
            EditorHeaderAction::SendPairedBlock(http_path, block_index) => {
                self.reconcile_active_buffer();
                self.start_paired_http_request(ctx, http_path, Some(block_index));
            }
            EditorHeaderAction::InsertSnippet(insertion) => {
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
            EditorHeaderAction::CopyCurl { index, resolve } => {
                self.copy_request_as_curl(ctx, Some(index), resolve);
            }
            EditorHeaderAction::OpenImportCurl => {
                self.open_curl_import_dialog();
            }
            EditorHeaderAction::CollapseAllFolds => {
                if let Some(buffer) = self.workspace.buffer() {
                    let path = buffer.path().to_path_buf();
                    if let Some(editor_state) = self.code_editors.get_mut(&path) {
                        editor_state.collapse_all_folds(buffer.text());
                        ctx.request_repaint();
                    }
                }
            }
            EditorHeaderAction::ExpandAllFolds => {
                if let Some(buffer) = self.workspace.buffer() {
                    let path = buffer.path().to_path_buf();
                    if let Some(editor_state) = self.code_editors.get_mut(&path) {
                        editor_state.expand_all_folds();
                        ctx.request_repaint();
                    }
                }
            }
        }
    }

    fn apply_problem_jump(
        &mut self,
        ctx: &egui::Context,
        jump: ProblemJump,
        line_markers: &[EditorLineMarker],
        undefined_lines: Vec<usize>,
    ) {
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
            self.pending_raw_jump = Some(RawJump {
                path: buffer.path().to_path_buf(),
                char_index: reqdeck_core::editor::line_start_char_index(buffer.text(), target_line),
            });
            self.focus_editor = true;
            ctx.request_repaint();
        }
    }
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
