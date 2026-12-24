use super::response_cache::{PanelResponseCache, RequestIdentity};
use crate::response::ResponseView;
use posterman_core::{fs_safe::PathMutation, response::ResponseState, script::ScriptOutcome};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

pub(super) struct InFlightRequest {
    pub(super) receiver: mpsc::Receiver<ScriptOutcome>,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) workspace_root: PathBuf,
    pub(super) session_generation: u64,
    pub(super) file_path: PathBuf,
    pub(super) request_id: Option<String>,
    pub(super) origin_prefix: String,
    pub(super) request_name: String,
    pub(super) environment_label: String,
    pub(super) origin: String,
    pub(super) identity: Option<RequestIdentity>,
    pub(super) generation: u64,
}

/// Active sequential "Send All" execution across a single `.http` file.
pub(super) struct SendAllBatch {
    pub(super) file_path: PathBuf,
    pub(super) next_index: usize,
    pub(super) total: usize,
    pub(super) completed: usize,
    pub(super) scripts_allowed: bool,
    pub(super) session_generation: u64,
    pub(super) panel_generation: u64,
}

/// Owns the active HTTP/script worker, response panel view, per-request response cache,
/// and paired-`.http` last-request memory so session resets and file mutations uphold
/// all invariants in one place.
#[derive(Default)]
pub(super) struct RequestSession {
    pub(super) http_worker: Option<InFlightRequest>,
    pub(super) send_all: Option<SendAllBatch>,
    pub(super) sending_block: Option<(PathBuf, usize)>,
    /// Keeps the response panel anchored to a request triggered via Raw gutter play or
    /// `Send All` until the cursor moves or the active file changes: `(path, cursor_index, block_index)`.
    pub(super) raw_panel_override: Option<(PathBuf, usize, usize)>,
    pub(super) response: ResponseView,
    pub(super) response_identity: Option<RequestIdentity>,
    pub(super) panel_cache: PanelResponseCache,
    pub(super) panel_generation: u64,
    pub(super) last_http_block: HashMap<PathBuf, (usize, String)>,
}

impl RequestSession {
    pub(super) fn is_sending(&self) -> bool {
        self.http_worker.is_some() || self.send_all.is_some()
    }

    pub(super) fn send_all_progress(&self) -> Option<(usize, usize)> {
        self.send_all
            .as_ref()
            .map(|batch| ((batch.next_index + 1).min(batch.total), batch.total))
    }

    /// Signal cancellation and detach any in-flight HTTP/script worker or active Send All batch.
    /// Returns `true` when an active worker or batch was cancelled.
    pub(super) fn cancel_in_flight(&mut self) -> bool {
        let had_batch = self.send_all.take().is_some();
        let Some(worker) = self.http_worker.take() else {
            return had_batch;
        };
        worker.cancel.store(true, Ordering::Relaxed);
        self.sending_block = None;
        self.response.cancel_pending();
        true
    }

    /// Cancel any in-flight worker and discard all cached responses (workspace or environment
    /// change). Pass `clear_last_blocks = true` when switching workspaces.
    pub(super) fn reset_for_session_change(&mut self, clear_last_blocks: bool) {
        self.send_all = None;
        self.raw_panel_override = None;
        if let Some(worker) = self.http_worker.take() {
            worker.cancel.store(true, Ordering::Relaxed);
        }
        self.sending_block = None;
        self.panel_generation = self.panel_generation.wrapping_add(1);
        self.panel_cache.clear();
        self.response_identity = None;
        self.response.load_state(ResponseState::default());
        if clear_last_blocks {
            self.last_http_block.clear();
        }
    }

    /// Whether the panel is already displaying `identity`.
    pub(super) fn is_displaying(&self, identity: Option<&RequestIdentity>) -> bool {
        self.response_identity.as_ref().map(|shown| &shown.key)
            == identity.map(|identity| &identity.key)
    }

    /// Move a completed response (or script report) into the session cache before switching away.
    pub(super) fn stash_displayed_response(&mut self) {
        let Some(identity) = self.response_identity.take() else {
            return;
        };
        if self.response.pending
            || (self.response.response.is_none() && self.response.script_report.is_none())
        {
            return;
        }
        let state = self.response.take_state();
        self.panel_cache.insert(identity, state);
    }

    /// Show `identity` in the panel, stashing the displayed request's response and
    /// restoring whatever was cached for the request being entered.
    pub(super) fn switch_response_panel(&mut self, identity: Option<RequestIdentity>) {
        self.stash_displayed_response();
        match identity {
            Some(identity) => {
                let cached = self.panel_cache.take(&identity);
                self.response_identity = Some(identity);
                self.response.load_state(cached.unwrap_or_default());
            }
            None => {
                self.response_identity = None;
                self.response.load_state(ResponseState::default());
            }
        }
    }

    /// Keep the response panel synchronized with `active`, preserving pending status if
    /// `active` matches the currently in-flight request.
    pub(super) fn sync_panel(&mut self, active: Option<RequestIdentity>) {
        if self.is_displaying(active.as_ref()) {
            return;
        }
        let active_key = active.as_ref().map(|identity| &identity.key);
        let pending_origin = self.http_worker.as_ref().and_then(|worker| {
            (worker.generation == self.panel_generation
                && worker.identity.as_ref().map(|identity| &identity.key) == active_key)
                .then(|| worker.origin.clone())
        });
        if let Some(origin) = pending_origin {
            self.stash_displayed_response();
            self.response.begin(origin);
            self.response_identity = active;
            return;
        }
        self.switch_response_panel(active);
    }

    /// Route a pre-send error onto the target request's response panel.
    pub(super) fn set_pre_send_error(
        &mut self,
        identity: Option<RequestIdentity>,
        origin_prefix: String,
        message: String,
    ) {
        if !self.is_displaying(identity.as_ref()) {
            self.switch_response_panel(identity);
        }
        self.response.set_pre_send_error(origin_prefix, message);
    }

    pub(super) fn apply_path_mutation(&mut self, mutation: PathMutation<'_>) {
        if mutation.is_noop() {
            return;
        }
        self.panel_cache.apply_path_mutation(mutation);
        match mutation {
            PathMutation::FileRenamed { .. } | PathMutation::DirRenamed { .. } => {
                for identity in self.response_identity.iter_mut().chain(
                    self.http_worker
                        .iter_mut()
                        .filter_map(|worker| worker.identity.as_mut()),
                ) {
                    if let Some(next) = mutation.rewrite(&identity.key.path) {
                        identity.key.path = next;
                    }
                }
                if let Some((sending_path, _)) = &mut self.sending_block
                    && let Some(next) = mutation.rewrite(sending_path)
                {
                    *sending_path = next;
                }
                if let Some(worker) = &mut self.http_worker
                    && let Some(next) = mutation.rewrite(&worker.file_path)
                {
                    worker.file_path = next;
                }
                if let Some(batch) = &mut self.send_all
                    && let Some(next) = mutation.rewrite(&batch.file_path)
                {
                    batch.file_path = next;
                }
                if let Some((override_path, _, _)) = &mut self.raw_panel_override
                    && let Some(next) = mutation.rewrite(override_path)
                {
                    *override_path = next;
                }
                let mut migrated = Vec::new();
                self.last_http_block.retain(|path, entry| {
                    if let Some(next) = mutation.rewrite(path) {
                        migrated.push((next, std::mem::take(entry)));
                        false
                    } else {
                        true
                    }
                });
                for (path, entry) in migrated {
                    self.last_http_block.insert(path, entry);
                }
            }
            PathMutation::FileDeleted(_) | PathMutation::DirDeleted(_) => {
                self.last_http_block
                    .retain(|p, _| !mutation.matches_deleted(p));
                if self
                    .response_identity
                    .as_ref()
                    .is_some_and(|identity| mutation.matches_deleted(&identity.key.path))
                {
                    self.response_identity = None;
                    self.response.load_state(ResponseState::default());
                }
                if self
                    .send_all
                    .as_ref()
                    .is_some_and(|batch| mutation.matches_deleted(&batch.file_path))
                {
                    self.send_all = None;
                }
                if self
                    .raw_panel_override
                    .as_ref()
                    .is_some_and(|(path, _, _)| mutation.matches_deleted(path))
                {
                    self.raw_panel_override = None;
                }
                let cancel_worker = self.http_worker.as_ref().is_some_and(|worker| {
                    mutation.matches_deleted(&worker.file_path)
                        || worker
                            .identity
                            .as_ref()
                            .is_some_and(|identity| mutation.matches_deleted(&identity.key.path))
                });
                if cancel_worker {
                    if let Some(worker) = self.http_worker.take() {
                        worker.cancel.store(true, Ordering::Relaxed);
                    }
                    self.sending_block = None;
                } else if self
                    .sending_block
                    .as_ref()
                    .is_some_and(|(sending_path, _)| mutation.matches_deleted(sending_path))
                {
                    self.sending_block = None;
                }
            }
        }
    }
}
