use super::response_cache::{PanelResponseCache, RequestIdentity};
use crate::response::ResponseView;
use posterman_core::{response::ResponseState, script::ScriptOutcome};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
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
    pub(super) discarded: bool,
}

/// Owns the active HTTP/script worker, response panel view, per-request response cache,
/// and paired-`.http` last-request memory so session resets and file mutations uphold
/// all invariants in one place.
#[derive(Default)]
pub(super) struct RequestSession {
    pub(super) http_worker: Option<InFlightRequest>,
    pub(super) sending_block: Option<(PathBuf, usize)>,
    pub(super) response: ResponseView,
    pub(super) response_identity: Option<RequestIdentity>,
    pub(super) panel_cache: PanelResponseCache,
    pub(super) panel_generation: u64,
    pub(super) last_http_block: HashMap<PathBuf, (usize, String)>,
}

impl RequestSession {
    pub(super) fn is_sending(&self) -> bool {
        self.http_worker.is_some()
    }

    /// Signal cancellation and detach any in-flight HTTP/script worker.
    /// Returns `true` when an active worker was cancelled.
    pub(super) fn cancel_in_flight(&mut self) -> bool {
        let Some(worker) = self.http_worker.take() else {
            return false;
        };
        worker.cancel.store(true, Ordering::Relaxed);
        self.sending_block = None;
        if self.response.pending {
            self.response.pending = false;
            self.response.origin.clear();
        }
        true
    }

    /// Cancel any in-flight worker and discard all cached responses (workspace or environment
    /// change). Pass `clear_last_blocks = true` when switching workspaces.
    pub(super) fn reset_for_session_change(&mut self, clear_last_blocks: bool) {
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

    pub(super) fn on_file_renamed(&mut self, old: &Path, new: &Path) {
        self.panel_cache.rename_file(old, new);
        for identity in self.response_identity.iter_mut().chain(
            self.http_worker
                .iter_mut()
                .filter_map(|worker| worker.identity.as_mut()),
        ) {
            if identity.key.path == old {
                identity.key.path = new.to_path_buf();
            }
        }
        if let Some((sending_path, _)) = &mut self.sending_block
            && *sending_path == old
        {
            *sending_path = new.to_path_buf();
        }
        if let Some(worker) = &mut self.http_worker
            && worker.file_path == old
        {
            worker.file_path = new.to_path_buf();
        }
        if let Some(entry) = self.last_http_block.remove(old) {
            self.last_http_block.insert(new.to_path_buf(), entry);
        }
    }

    pub(super) fn on_dir_renamed(&mut self, old: &Path, new: &Path) {
        self.panel_cache.rename_dir(old, new);
        for identity in self.response_identity.iter_mut().chain(
            self.http_worker
                .iter_mut()
                .filter_map(|worker| worker.identity.as_mut()),
        ) {
            if let Ok(rest) = identity.key.path.strip_prefix(old) {
                identity.key.path = new.join(rest);
            }
        }
        if let Some((sending_path, _)) = &mut self.sending_block
            && let Ok(rest) = sending_path.strip_prefix(old)
        {
            *sending_path = new.join(rest);
        }
        if let Some(worker) = &mut self.http_worker
            && let Ok(rest) = worker.file_path.strip_prefix(old)
        {
            worker.file_path = new.join(rest);
        }
        let old_keys: Vec<PathBuf> = self
            .last_http_block
            .keys()
            .filter(|p| p.starts_with(old))
            .cloned()
            .collect();
        for old_path in old_keys {
            if let Some(entry) = self.last_http_block.remove(&old_path)
                && let Ok(rest) = old_path.strip_prefix(old)
            {
                self.last_http_block.insert(new.join(rest), entry);
            }
        }
    }

    pub(super) fn on_file_deleted(&mut self, path: &Path) {
        self.panel_cache.remove_file(path);
        self.last_http_block.remove(path);
        self.forget_path(path, false);
    }

    pub(super) fn on_dir_deleted(&mut self, path: &Path) {
        self.panel_cache.remove_dir(path);
        self.last_http_block.retain(|p, _| !p.starts_with(path));
        self.forget_path(path, true);
    }

    fn forget_path(&mut self, path: &Path, is_dir: bool) {
        let matches = |candidate: &Path| {
            if is_dir {
                candidate.starts_with(path)
            } else {
                candidate == path
            }
        };
        if self
            .response_identity
            .as_ref()
            .is_some_and(|identity| matches(&identity.key.path))
        {
            self.response_identity = None;
            self.response.load_state(ResponseState::default());
        }
        let cancel_worker = self.http_worker.as_ref().is_some_and(|worker| {
            matches(&worker.file_path)
                || worker
                    .identity
                    .as_ref()
                    .is_some_and(|identity| matches(&identity.key.path))
        });
        if cancel_worker {
            if let Some(worker) = self.http_worker.take() {
                worker.cancel.store(true, Ordering::Relaxed);
            }
            self.sending_block = None;
        } else if self
            .sending_block
            .as_ref()
            .is_some_and(|(sending_path, _)| matches(sending_path))
        {
            self.sending_block = None;
        }
    }
}
