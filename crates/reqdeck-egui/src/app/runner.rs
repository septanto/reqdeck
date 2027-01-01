use super::{
    ReqDeckApp,
    modals::{ActiveModal, PendingTrustRequest, TrustScriptsModal},
    request_session::{InFlightRequest, SendAllBatch},
    response_cache::RequestIdentity,
};
use crate::{cards::EditorViewMode, theme};
use anyhow::Result;
use eframe::egui;
use reqdeck_core::{
    editor::SyntaxKind,
    env::SecretMask,
    parser,
    response::ResponseState,
    runner::{StepStatus, classify_outcome},
    script::{self, ScriptOutcome},
};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

fn format_origin_prefix(root: &Path, rel_path: &Path) -> String {
    format!(
        "{} · {}",
        theme::format_workspace_path(root).folder_name,
        reqdeck_core::fs_safe::format_posix_path(rel_path)
    )
}

impl ReqDeckApp {
    pub(super) fn launch_prepared_request(
        &mut self,
        ctx: &egui::Context,
        pending: PendingTrustRequest,
    ) {
        let full_origin = format!(
            "{} · {} · {} · env: {}",
            pending.origin_prefix,
            pending.prepared.name,
            pending.prepared.request.method,
            pending.environment_label
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let repaint_ctx = ctx.clone();
        let workspace_root = pending.prepared.workspace_root.clone();
        let session_generation = self.workspace.session_generation();
        let file_path = pending.prepared.file_path.clone();
        let request_id = pending.prepared.request_id.clone();
        let request_name = pending.prepared.name.clone();
        match script::spawn(pending.prepared, Arc::clone(&cancel), move || {
            repaint_ctx.request_repaint()
        }) {
            Ok(receiver) => {
                if !self.session.is_displaying(pending.identity.as_ref()) {
                    self.session.switch_response_panel(pending.identity.clone());
                }
                self.session.response.begin(full_origin.clone());
                self.session.response_identity = pending.identity.clone();
                self.session.http_worker = Some(InFlightRequest {
                    receiver,
                    cancel,
                    workspace_root,
                    session_generation,
                    file_path,
                    request_id,
                    origin_prefix: pending.origin_prefix,
                    request_name,
                    environment_label: pending.environment_label,
                    origin: full_origin,
                    identity: pending.identity,
                    generation: self.session.panel_generation,
                });
                self.session.sending_block = pending
                    .block_index
                    .zip(pending.buffer_path)
                    .map(|(idx, path)| (path, idx));
                if let Some((path, idx)) = &self.session.sending_block
                    && self
                        .workspace
                        .buffer()
                        .is_some_and(|b| b.path() == path.as_path())
                    && (self.prefs.editor_mode == EditorViewMode::Raw
                        || self.cards.is_raw_fallback(path))
                {
                    self.session.raw_panel_override =
                        Some((path.clone(), self.workspace.cursor_index(), *idx));
                }
                self.error = None;
                self.status = if let Some((step, total)) = self.session.send_all_progress() {
                    format!("Sending {step}/{total}…")
                } else {
                    "Sending request…".into()
                };
            }
            Err(error) => {
                self.session.send_all = None;
                self.report_pre_send_error(ctx, pending.identity, pending.origin_prefix, error);
                return;
            }
        }
        ctx.request_repaint();
    }

    fn submit_prepared_request(&mut self, ctx: &egui::Context, pending: PendingTrustRequest) {
        if pending.prepared.script.is_some()
            && !self
                .state
                .is_workspace_trusted(&pending.prepared.workspace_root)
        {
            self.modal = Some(ActiveModal::TrustScripts(Box::new(TrustScriptsModal::new(
                pending,
            ))));
            ctx.request_repaint();
            return;
        }
        self.launch_prepared_request(ctx, pending);
    }

    fn report_pre_send_error(
        &mut self,
        ctx: &egui::Context,
        identity: Option<RequestIdentity>,
        origin_prefix: String,
        error: anyhow::Error,
    ) {
        let message = format!("{error:#}");
        self.error = Some(message.clone());
        // Show the failure on the request it belongs to, not on whichever request happens to be displayed.
        self.session
            .set_pre_send_error(identity, origin_prefix, message);
        self.status = "Request not sent".into();
        ctx.request_repaint();
    }

    pub(super) fn start_send_all(&mut self, ctx: &egui::Context) {
        if self.session.is_sending() {
            return;
        }
        self.reconcile_active_buffer();

        let Some((buffer_path, total)) = self
            .workspace
            .buffer()
            .filter(|b| b.syntax_kind() == SyntaxKind::Http)
            .map(|b| {
                (
                    b.path().to_path_buf(),
                    parser::parse_document(b.text()).blocks.len(),
                )
            })
        else {
            self.start_request(ctx, None);
            return;
        };

        if total == 0 {
            self.start_request(ctx, None);
            return;
        }
        if total == 1 {
            self.start_request(ctx, Some(0));
            return;
        }

        if let Err(error) = self.workspace.save() {
            let origin_prefix = self
                .workspace
                .root()
                .map(|root| format_origin_prefix(root, &buffer_path))
                .unwrap_or_else(|| "No selected request".into());
            let identity = self.request_identity(Some(0));
            self.report_pre_send_error(ctx, identity, origin_prefix, error);
            return;
        }

        self.session.send_all = Some(SendAllBatch {
            file_path: buffer_path,
            next_index: 0,
            total,
            scripts_allowed: self.scripts_enabled,
            session_generation: self.workspace.session_generation(),
            panel_generation: self.session.panel_generation,
        });
        self.advance_send_all(ctx);
    }

    fn advance_send_all(&mut self, ctx: &egui::Context) {
        let Some((file_path, index, total, scripts_allowed, session_gen, panel_gen)) =
            self.session.send_all.as_ref().map(|b| {
                (
                    b.file_path.clone(),
                    b.next_index,
                    b.total,
                    b.scripts_allowed,
                    b.session_generation,
                    b.panel_generation,
                )
            })
        else {
            return;
        };

        if index >= total {
            self.session.send_all = None;
            self.status = format!("Sent all {total} requests");
            ctx.request_repaint();
            return;
        }
        if session_gen != self.workspace.session_generation()
            || panel_gen != self.session.panel_generation
        {
            self.session.send_all = None;
            return;
        }

        let Some(root) = self.workspace.root().map(Path::to_path_buf) else {
            self.session.send_all = None;
            return;
        };
        let origin_prefix = format_origin_prefix(&root, &file_path);
        let env_label = self.workspace.environment_label();
        let active_is_target = self
            .workspace
            .buffer()
            .is_some_and(|b| b.path() == file_path.as_path());

        let (prepared_result, identity) = if active_is_target {
            let identity = self.request_identity(Some(index));
            let prepared = self
                .workspace
                .prepare_request_by_index_with_scripts(index, scripts_allowed);
            (prepared, identity)
        } else {
            let mut chosen_identity = None;
            let cards = &mut self.cards;
            let res = self.workspace.prepare_request_in_file(
                &file_path,
                index,
                scripts_allowed,
                |idx, block| {
                    chosen_identity = Some(Self::build_request_identity(
                        cards,
                        file_path.clone(),
                        idx,
                        block,
                    ));
                },
            );
            (res.map(|(prepared, _)| prepared), chosen_identity)
        };

        match prepared_result {
            Ok(prepared) => {
                self.submit_prepared_request(
                    ctx,
                    PendingTrustRequest {
                        prepared,
                        identity,
                        origin_prefix,
                        environment_label: env_label,
                        block_index: Some(index),
                        buffer_path: Some(file_path),
                    },
                );
            }
            Err(error) => {
                self.session.send_all = None;
                if active_is_target
                    && (self.prefs.editor_mode == EditorViewMode::Raw
                        || self.cards.is_raw_fallback(&file_path))
                {
                    self.session.raw_panel_override =
                        Some((file_path.clone(), self.workspace.cursor_index(), index));
                }
                self.report_pre_send_error(ctx, identity, origin_prefix, error);
                self.status = format!(
                    "Send All stopped at {}/{total} · request not sent",
                    index + 1
                );
            }
        }
    }

    pub(super) fn copy_request_as_curl(
        &mut self,
        ctx: &egui::Context,
        block_index: Option<usize>,
        resolve: bool,
    ) {
        self.reconcile_active_buffer();
        match self.workspace.export_request_as_curl(block_index, resolve) {
            Ok(exported) => {
                ctx.copy_text(exported.command);
                self.error = None;
                self.status = if !resolve {
                    "Copied as cURL".into()
                } else if exported.used_secrets {
                    "Copied as cURL with values · contains secrets".into()
                } else {
                    "Copied as cURL with values".into()
                };
                if let Some(warning) = exported.warnings.first() {
                    self.status = format!("{} · {warning}", self.status);
                }
                ctx.request_repaint();
            }
            Err(error) => {
                self.error = Some(format!("{error:#}"));
                ctx.request_repaint();
            }
        }
    }

    pub(super) fn start_request(&mut self, ctx: &egui::Context, block_index: Option<usize>) {
        if self.session.is_sending() {
            return;
        }
        self.reconcile_active_buffer();

        // Support in-place re-run when editing a `.http.js` sidecar (autosaves the script first).
        if block_index.is_none()
            && let Some(http_path) = self.paired_http_for_open_sidecar()
        {
            self.start_paired_http_request(ctx, http_path, None);
            return;
        }

        let identity = self.request_identity(block_index);
        let origin_prefix = match (self.workspace.root(), self.workspace.buffer()) {
            (Some(root), Some(buffer)) => format_origin_prefix(root, buffer.path()),
            _ => "No selected request".into(),
        };
        let buffer_path = self
            .workspace
            .buffer()
            .map(|buffer| buffer.path().to_path_buf());
        let env_label = self.workspace.environment_label();
        let prepared = match block_index {
            Some(index) => self
                .workspace
                .prepare_request_by_index_with_scripts(index, self.scripts_enabled),
            None => self
                .workspace
                .prepare_request_with_scripts(self.scripts_enabled),
        };
        match prepared {
            Ok(prepared) => {
                if let Some((path, rev, idx, doc)) = self.resolve_request_block(block_index)
                    && let Some(block) = doc.blocks.get(idx)
                {
                    self.record_active_request(&path, rev, idx, block);
                }
                self.submit_prepared_request(
                    ctx,
                    PendingTrustRequest {
                        prepared,
                        identity,
                        origin_prefix,
                        environment_label: env_label,
                        block_index,
                        buffer_path,
                    },
                );
            }
            Err(error) => {
                self.report_pre_send_error(ctx, identity, origin_prefix, error);
            }
        }
    }

    pub(super) fn start_paired_http_request(
        &mut self,
        ctx: &egui::Context,
        http_path: PathBuf,
        explicit_index: Option<usize>,
    ) {
        if self.session.is_sending() {
            return;
        }
        let Some(root) = self.workspace.root().map(Path::to_path_buf) else {
            return;
        };
        let origin_prefix = format_origin_prefix(&root, &http_path);
        let env_label = self.workspace.environment_label();
        let target_index = explicit_index.unwrap_or_else(|| {
            self.session
                .last_http_block
                .get(&http_path)
                .map(|(idx, _)| *idx)
                .unwrap_or(0)
        });

        let mut chosen_identity = None;
        let cards = &mut self.cards;
        let prepared_result = self.workspace.prepare_request_in_file(
            &http_path,
            target_index,
            self.scripts_enabled,
            |idx, block| {
                chosen_identity = Some(Self::build_request_identity(
                    cards,
                    http_path.clone(),
                    idx,
                    block,
                ));
            },
        );

        match prepared_result {
            Ok((prepared, chosen_index)) => {
                self.session
                    .last_http_block
                    .insert(http_path.clone(), (chosen_index, prepared.name.clone()));
                self.submit_prepared_request(
                    ctx,
                    PendingTrustRequest {
                        prepared,
                        identity: chosen_identity,
                        origin_prefix,
                        environment_label: env_label,
                        block_index: Some(chosen_index),
                        buffer_path: Some(http_path),
                    },
                );
            }
            Err(error) => {
                self.report_pre_send_error(ctx, chosen_identity, origin_prefix, error);
            }
        }
    }

    pub(super) fn poll_http_worker(&mut self, ctx: &egui::Context) {
        let Some(in_flight) = &self.session.http_worker else {
            return;
        };
        let outcome = match in_flight.receiver.try_recv() {
            Ok(outcome) => outcome,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => ScriptOutcome {
                response: Err(anyhow::anyhow!("HTTP worker stopped unexpectedly")),
                report: None,
                overlay: Vec::new(),
                effective_method: String::new(),
                effective_url: String::new(),
                observed_secrets: SecretMask::default(),
            },
        };
        let Some(in_flight) = self.session.http_worker.take() else {
            return;
        };
        self.session.sending_block = None;
        if in_flight.generation != self.session.panel_generation {
            self.session.send_all = None;
            self.status = "Response discarded · workspace or environment changed".into();
            return;
        }

        // Apply script overlay only when workspace and session generation still match the send snapshot.
        if !outcome.overlay.is_empty()
            && let Err(err) = self.workspace.apply_script_overlay_in_session(
                in_flight.session_generation,
                &in_flight.workspace_root,
                &outcome.overlay,
            )
        {
            self.error = Some(format!("Could not apply script variables: {err:#}"));
        }

        let mut cached_as = None;
        if let Ok(response) = &outcome.response
            && let Some(request_id) = in_flight.request_id
            && self.workspace.record_named_response_in_session(
                in_flight.session_generation,
                &in_flight.workspace_root,
                in_flight.file_path,
                request_id.clone(),
                response,
            )
        {
            cached_as = Some(request_id);
        }

        let final_origin = if !outcome.effective_method.is_empty() {
            format!(
                "{} · {} · {} · env: {}",
                in_flight.origin_prefix,
                in_flight.request_name,
                outcome.effective_method,
                in_flight.environment_label
            )
        } else {
            in_flight.origin
        };

        let step_status = classify_outcome(
            &outcome.response,
            outcome.report.as_ref(),
            in_flight.cancel.load(Ordering::Relaxed),
        );
        let failed_tests = outcome
            .report
            .as_ref()
            .map_or(0, reqdeck_core::script::HookReport::failed_test_count);

        self.status = format_outcome_status(
            &outcome.response,
            outcome.report.as_ref(),
            cached_as.as_deref(),
        );

        let displayed = self.session.is_displaying(in_flight.identity.as_ref());
        match in_flight.identity {
            // The user navigated to another request while this one was in flight: keep the
            // result for the request it belongs to instead of overwriting the panel.
            Some(identity) if !displayed => {
                let mut state = ResponseState::default();
                state.begin(final_origin);
                state.finish_with_script(outcome.response, outcome.report);
                state.cached_as = cached_as;
                self.session.panel_cache.insert(identity, state);
            }
            _ => {
                self.session.response.finish_request(
                    final_origin,
                    outcome.response,
                    outcome.report,
                    cached_as,
                );
            }
        }

        if self.session.send_all.is_some() {
            if step_status.should_stop_batch() {
                let Some(batch) = self.session.send_all.take() else {
                    return;
                };
                let step = batch.next_index + 1;
                let total = batch.total;
                self.status = match step_status {
                    StepStatus::Aborted => {
                        format!("Send All stopped at {step}/{total} · request aborted by script")
                    }
                    StepStatus::ScriptError => {
                        format!("Send All stopped at {step}/{total} · script error")
                    }
                    StepStatus::ChecksFailed => {
                        let noun = if failed_tests == 1 {
                            "assertion"
                        } else {
                            "assertions"
                        };
                        format!("Send All stopped at {step}/{total} · {failed_tests} {noun} failed")
                    }
                    StepStatus::Cancelled => {
                        format!("Send All stopped at {step}/{total} · cancelled")
                    }
                    StepStatus::TransportError | StepStatus::PrepareError | StepStatus::Passed => {
                        format!("Send All stopped at {step}/{total} · request failed")
                    }
                };
                ctx.request_repaint();
            } else {
                let finished_all = if let Some(batch) = &mut self.session.send_all {
                    batch.next_index += 1;
                    if batch.next_index >= batch.total {
                        Some(batch.total)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(total) = finished_all {
                    self.session.send_all = None;
                    self.status = format!("Sent all {total} requests");
                    ctx.request_repaint();
                } else {
                    self.advance_send_all(ctx);
                }
            }
        }
    }
}

fn format_outcome_status(
    response: &Result<reqdeck_core::http::HttpResponse>,
    report: Option<&reqdeck_core::script::HookReport>,
    cached_as: Option<&str>,
) -> String {
    match response {
        Ok(_) => {
            let mut parts = vec!["Response received".to_owned()];
            if let Some(id) = cached_as {
                parts.push(format!("cached as @{id}"));
            }
            if let Some(report) = report {
                let passed = report.passed_count();
                let failed = report.failed_test_count();
                if failed > 0 {
                    let noun = if failed == 1 { "check" } else { "checks" };
                    parts.push(format!("{failed} {noun} failed"));
                } else if report.has_hook_error() {
                    parts.push("script error".to_owned());
                } else if passed > 0 {
                    let noun = if passed == 1 { "check" } else { "checks" };
                    parts.push(format!("{passed} {noun} passed"));
                }
            }
            parts.join(" · ")
        }
        Err(_) => {
            if let Some(report) = report {
                if report.aborted.is_some() {
                    return "Request aborted by script · see Scripts tab".into();
                }
                if report.has_hook_error() {
                    return "Script failed · see Scripts tab".into();
                }
            }
            "Request failed · see response pane".into()
        }
    }
}
