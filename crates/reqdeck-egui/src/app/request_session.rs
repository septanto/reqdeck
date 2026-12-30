use super::response_cache::{BlockKey, PanelResponseCache, RequestIdentity, ResponseKey};
use crate::response::ResponseView;
use reqdeck_core::{
    fs_safe::PathMutation,
    response::ResponseState,
    script::{HookReport, ScriptOutcome},
};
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
}

/// Active sequential "Send All" execution across a single `.http` file.
pub(super) struct SendAllBatch {
    pub(super) file_path: PathBuf,
    pub(super) next_index: usize,
    pub(super) total: usize,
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

    /// Script report of the last run of `identity`, whether or not the panel shows it.
    pub(super) fn script_report_for(&self, identity: &RequestIdentity) -> Option<&HookReport> {
        if self.is_displaying(Some(identity)) {
            self.response.script_report()
        } else {
            self.panel_cache.get(identity)?.script_report.as_ref()
        }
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

    /// Keep the responses of a request whose identity changed, without a change to the request.
    pub(super) fn rename_block(&mut self, path: &Path, old: BlockKey, new: BlockKey) {
        let key = |block| ResponseKey {
            path: path.to_path_buf(),
            block,
        };
        let (old, new) = (key(old), key(new));
        let displayed_matched = self
            .response_identity
            .as_ref()
            .is_some_and(|identity| identity.key == old);
        for identity in self.response_identity.iter_mut().chain(
            self.http_worker
                .iter_mut()
                .filter_map(|worker| worker.identity.as_mut()),
        ) {
            if identity.key == old {
                identity.key = new.clone();
            }
        }
        if displayed_matched
            && let (BlockKey::Named(old_id), BlockKey::Named(new_id)) = (&old.block, &new.block)
        {
            self.response.rename_cached_as(old_id, new_id);
        }
        // A response still on its way is cached under the new name.
        if let Some(worker) = &mut self.http_worker
            && (worker.identity.as_ref()).is_some_and(|identity| identity.key == new)
            && let BlockKey::Named(id) = &new.block
        {
            worker.request_id = Some(id.clone());
        }
        self.panel_cache.rename_key(&old, new);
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

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use reqdeck_core::http::HttpResponse;
    use std::time::Duration;

    const PATHS: &[&str] = &["auth/a.http", "auth/b.http", "api/c.http"];
    const BLOCKS: &[&str] = &["req1", "req2"];

    fn make_identity(path: &str, name: &str) -> RequestIdentity {
        RequestIdentity {
            key: ResponseKey {
                path: PathBuf::from(path),
                block: BlockKey::Named(name.to_owned()),
            },
            signature: format!("GET /{name}"),
        }
    }

    fn make_http_response(body: &str) -> HttpResponse {
        HttpResponse {
            status: 200,
            reason: "OK".into(),
            url: "http://localhost".into(),
            elapsed: Duration::ZERO,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
            pretty_json: None,
            json_tree: None,
            format: reqdeck_core::response_format::ResponseFormat::Plain,
            prepared: None,
        }
    }

    fn spawn_fake_worker(session: &mut RequestSession, path: &str, name: &str) -> Arc<AtomicBool> {
        let (_tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let identity = make_identity(path, name);
        session.sync_panel(Some(identity.clone()));
        session.response.begin(format!("{path} · {name}"));
        session.sending_block = Some((PathBuf::from(path), 0));
        session.http_worker = Some(InFlightRequest {
            receiver: rx,
            cancel: Arc::clone(&cancel),
            workspace_root: PathBuf::from("/ws"),
            session_generation: 0,
            file_path: PathBuf::from(path),
            request_id: Some(name.to_owned()),
            origin_prefix: path.to_owned(),
            request_name: name.to_owned(),
            environment_label: "None".into(),
            origin: format!("{path} · {name}"),
            identity: Some(identity),
            generation: session.panel_generation,
        });
        cancel
    }

    #[derive(Clone, Debug)]
    enum SessionOp {
        StartWorker { path_idx: usize, block_idx: usize },
        FinishResponse,
        SyncPanel(Option<(usize, usize)>),
        CancelInFlight,
        Reset { clear_last_blocks: bool },
        RenameFile,
        RenameDir,
        DeleteDir,
        DeleteFile,
    }

    fn op_strategy() -> impl Strategy<Value = SessionOp> {
        prop_oneof![
            (0usize..PATHS.len(), 0usize..BLOCKS.len()).prop_map(|(path_idx, block_idx)| {
                SessionOp::StartWorker {
                    path_idx,
                    block_idx,
                }
            }),
            Just(SessionOp::FinishResponse),
            prop::option::of((0usize..PATHS.len(), 0usize..BLOCKS.len()))
                .prop_map(SessionOp::SyncPanel),
            Just(SessionOp::CancelInFlight),
            any::<bool>().prop_map(|clear_last_blocks| SessionOp::Reset { clear_last_blocks }),
            Just(SessionOp::RenameFile),
            Just(SessionOp::RenameDir),
            Just(SessionOp::DeleteDir),
            Just(SessionOp::DeleteFile),
        ]
    }

    proptest! {
        #[test]
        fn request_session_state_machine_preserves_safety_invariants(
            ops in prop::collection::vec(op_strategy(), 1..40),
        ) {
            let mut session = RequestSession::default();
            let mut active_cancel: Option<Arc<AtomicBool>> = None;

            for op in ops {
                match op {
                    SessionOp::StartWorker { path_idx, block_idx } => {
                        session.cancel_in_flight();
                        session.last_http_block.insert(
                            PathBuf::from(PATHS[path_idx]),
                            (block_idx, BLOCKS[block_idx].to_owned()),
                        );
                        session.raw_panel_override = Some((
                            PathBuf::from(PATHS[path_idx]),
                            0,
                            block_idx,
                        ));
                        session.send_all = Some(SendAllBatch {
                            file_path: PathBuf::from(PATHS[path_idx]),
                            next_index: 0,
                            total: 2,
                            scripts_allowed: false,
                            session_generation: 0,
                            panel_generation: session.panel_generation,
                        });
                        active_cancel = Some(spawn_fake_worker(
                            &mut session,
                            PATHS[path_idx],
                            BLOCKS[block_idx],
                        ));
                        prop_assert!(session.is_sending());
                        prop_assert!(session.response.pending);
                    }
                    SessionOp::FinishResponse => {
                        if let Some(worker) = session.http_worker.take() {
                            session.sending_block = None;
                            session.response.finish_request(
                                worker.origin,
                                Ok(make_http_response("done")),
                                None,
                                None,
                            );
                            active_cancel = None;
                            prop_assert!(!session.response.pending);
                        }
                    }
                    SessionOp::SyncPanel(target) => {
                        let target_id = target.map(|(p, b)| make_identity(PATHS[p], BLOCKS[b]));
                        let matches_in_flight = session.http_worker.as_ref().is_some_and(|w| {
                            w.generation == session.panel_generation
                                && w.identity.as_ref().map(|i| &i.key)
                                    == target_id.as_ref().map(|i| &i.key)
                        });
                        session.sync_panel(target_id.clone());
                        prop_assert!(session.is_displaying(target_id.as_ref()));
                        if matches_in_flight {
                            prop_assert!(session.response.pending);
                        }
                    }
                    SessionOp::CancelInFlight => {
                        let had = session.is_sending();
                        let cancelled = session.cancel_in_flight();
                        prop_assert_eq!(cancelled, had);
                        prop_assert!(!session.is_sending());
                        prop_assert!(session.sending_block.is_none());
                        prop_assert!(!session.response.pending);
                        if let Some(flag) = active_cancel.take() {
                            prop_assert!(flag.load(Ordering::Relaxed));
                        }
                    }
                    SessionOp::Reset { clear_last_blocks } => {
                        let prev_gen = session.panel_generation;
                        let prev_last_count = session.last_http_block.len();
                        session.reset_for_session_change(clear_last_blocks);
                        prop_assert_eq!(session.panel_generation, prev_gen.wrapping_add(1));
                        prop_assert!(!session.is_sending());
                        prop_assert!(session.sending_block.is_none());
                        prop_assert!(session.raw_panel_override.is_none());
                        prop_assert!(session.response_identity.is_none());
                        prop_assert!(session.panel_cache.is_empty());
                        prop_assert!(!session.response.pending);
                        if clear_last_blocks {
                            prop_assert!(session.last_http_block.is_empty());
                        } else {
                            prop_assert_eq!(session.last_http_block.len(), prev_last_count);
                        }
                        if let Some(flag) = active_cancel.take() {
                            prop_assert!(flag.load(Ordering::Relaxed));
                        }
                    }
                    SessionOp::RenameFile => {
                        session.apply_path_mutation(PathMutation::FileRenamed {
                            old: Path::new("auth/a.http"),
                            new: Path::new("auth/a2.http"),
                        });
                        if let Some(id) = &session.response_identity {
                            prop_assert_ne!(id.key.path.as_path(), Path::new("auth/a.http"));
                        }
                        if let Some(w) = &session.http_worker {
                            prop_assert_ne!(w.file_path.as_path(), Path::new("auth/a.http"));
                        }
                        if let Some(batch) = &session.send_all {
                            prop_assert_ne!(batch.file_path.as_path(), Path::new("auth/a.http"));
                        }
                        if let Some((path, _, _)) = &session.raw_panel_override {
                            prop_assert_ne!(path.as_path(), Path::new("auth/a.http"));
                        }
                        prop_assert!(!session.last_http_block.contains_key(Path::new("auth/a.http")));
                    }
                    SessionOp::RenameDir => {
                        session.apply_path_mutation(PathMutation::DirRenamed {
                            old: Path::new("auth"),
                            new: Path::new("identity"),
                        });
                        if let Some(id) = &session.response_identity {
                            prop_assert!(!id.key.path.starts_with("auth"));
                        }
                        if let Some(w) = &session.http_worker {
                            prop_assert!(!w.file_path.starts_with("auth"));
                        }
                        if let Some(batch) = &session.send_all {
                            prop_assert!(!batch.file_path.starts_with("auth"));
                        }
                        if let Some((path, _, _)) = &session.raw_panel_override {
                            prop_assert!(!path.starts_with("auth"));
                        }
                        prop_assert!(session.last_http_block.keys().all(|p| !p.starts_with("auth")));
                    }
                    SessionOp::DeleteDir => {
                        let worker_in_auth = session
                            .http_worker
                            .as_ref()
                            .is_some_and(|w| w.file_path.starts_with("auth"));
                        session.apply_path_mutation(PathMutation::DirDeleted(Path::new("auth")));
                        if worker_in_auth {
                            prop_assert!(session.http_worker.is_none());
                            if let Some(flag) = active_cancel.take() {
                                prop_assert!(flag.load(Ordering::Relaxed));
                            }
                        } else if let Some(flag) = &active_cancel {
                            prop_assert!(!flag.load(Ordering::Relaxed));
                        }
                        if let Some(id) = &session.response_identity {
                            prop_assert!(!id.key.path.starts_with("auth"));
                        }
                        if let Some(batch) = &session.send_all {
                            prop_assert!(!batch.file_path.starts_with("auth"));
                        }
                        if let Some((path, _, _)) = &session.raw_panel_override {
                            prop_assert!(!path.starts_with("auth"));
                        }
                        prop_assert!(session.last_http_block.keys().all(|p| !p.starts_with("auth")));
                    }
                    SessionOp::DeleteFile => {
                        let worker_in_c = session
                            .http_worker
                            .as_ref()
                            .is_some_and(|w| w.file_path == Path::new("api/c.http"));
                        session.apply_path_mutation(PathMutation::FileDeleted(Path::new("api/c.http")));
                        if worker_in_c {
                            prop_assert!(session.http_worker.is_none());
                            if let Some(flag) = active_cancel.take() {
                                prop_assert!(flag.load(Ordering::Relaxed));
                            }
                        } else if let Some(flag) = &active_cancel {
                            prop_assert!(!flag.load(Ordering::Relaxed));
                        }
                        if let Some(id) = &session.response_identity {
                            prop_assert_ne!(id.key.path.as_path(), Path::new("api/c.http"));
                        }
                        if let Some(batch) = &session.send_all {
                            prop_assert_ne!(batch.file_path.as_path(), Path::new("api/c.http"));
                        }
                        if let Some((path, _, _)) = &session.raw_panel_override {
                            prop_assert_ne!(path.as_path(), Path::new("api/c.http"));
                        }
                        prop_assert!(!session.last_http_block.contains_key(Path::new("api/c.http")));
                    }
                }
            }
        }
    }
}
