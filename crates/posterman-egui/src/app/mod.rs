mod modals;
mod panels;
mod response_cache;

use crate::{
    cards::{CardViewState, EditorViewMode},
    editor::{self, HighlightCache},
    explorer::ExplorerState,
    file_dialog::FileDialog,
    finder::FileFinder,
    pins::PinSidebarAction,
    response::{ResponseView, SplitDirection},
    theme::{self, Palette},
};
use anyhow::{Context, Result};
use eframe::egui;
use modals::{ActiveModal, PendingTrustRequest};
use posterman_core::{
    editor::{EditorBuffer, SyntaxKind},
    env, explorer, fs_safe, parser,
    response::{ResponseState, ResponseTab},
    script::{self, ScriptLocation, ScriptOutcome, discover},
    state::{EditorModePreference, SplitPreference, StateStore, UiPreferences},
    workspace::{self, Workspace},
};
use response_cache::{BlockKey, PanelResponseCache, RequestIdentity, ResponseKey};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

struct CachedDocument {
    path: PathBuf,
    buffer_revision: u64,
    doc: Arc<parser::Document>,
    reconciled: bool,
}

struct CachedKnownVars {
    path: PathBuf,
    buffer_revision: u64,
    env_revision: u64,
    known: Option<Arc<BTreeSet<String>>>,
    revision: u64,
}

struct CachedVariables {
    path: PathBuf,
    buffer_revision: u64,
    env_revision: u64,
    variables: Option<Arc<env::Variables>>,
}

struct RawJump {
    path: PathBuf,
    char_index: usize,
    line: usize,
}

struct InFlightRequest {
    receiver: mpsc::Receiver<ScriptOutcome>,
    cancel: Arc<AtomicBool>,
    workspace_root: PathBuf,
    selected_environment: Option<PathBuf>,
    file_path: PathBuf,
    request_id: Option<String>,
    origin_prefix: String,
    request_name: String,
    environment_label: String,
    origin: String,
    identity: Option<RequestIdentity>,
    generation: u64,
    discarded: bool,
}

pub struct PostermanApp {
    workspace: Workspace,
    state: StateStore,
    highlight: HighlightCache,
    cards: CardViewState,
    explorer_ui: ExplorerState,
    sidebar_open: bool,
    scripts_enabled: bool,
    last_http_block: HashMap<PathBuf, (usize, String)>,
    error: Option<String>,
    status: String,
    folder_picker: Option<mpsc::Receiver<Option<PathBuf>>>,
    modal: Option<ActiveModal>,
    discard_on_exit: bool,
    focus_editor: bool,
    pending_raw_jump: Option<RawJump>,
    http_worker: Option<InFlightRequest>,
    sending_block: Option<(PathBuf, usize)>,
    response: ResponseView,
    response_identity: Option<RequestIdentity>,
    panel_cache: PanelResponseCache,
    panel_generation: u64,
    dark: bool,
    styled: bool,
    split: SplitDirection,
    doc_cache: Option<CachedDocument>,
    known_vars_cache: Option<CachedKnownVars>,
    known_vars_seq: u64,
    variables_cache: Option<CachedVariables>,
}

impl PostermanApp {
    pub fn new(initial_workspace: Option<PathBuf>) -> Self {
        #[cfg(test)]
        let storage_path = None;
        #[cfg(not(test))]
        let storage_path = posterman_core::state::default_storage_path();
        Self::new_with_state_path(initial_workspace, storage_path)
    }

    pub fn new_with_state_path(
        initial_workspace: Option<PathBuf>,
        storage_path: Option<PathBuf>,
    ) -> Self {
        let mut state = StateStore::with_storage_path(storage_path);
        let load_warning = state.take_load_warning();
        let prefs = state.ui_preferences();
        let mut cards = CardViewState::default();
        cards.mode = match prefs.editor_mode {
            EditorModePreference::Cards => EditorViewMode::Cards,
            EditorModePreference::Raw => EditorViewMode::Raw,
        };
        let split = match prefs.split {
            SplitPreference::Horizontal => SplitDirection::Horizontal,
            SplitPreference::Vertical => SplitDirection::Vertical,
        };
        let mut app = Self {
            workspace: Workspace::default(),
            state,
            highlight: HighlightCache::default(),
            cards,
            explorer_ui: ExplorerState::default(),
            sidebar_open: prefs.sidebar_open,
            scripts_enabled: true,
            last_http_block: HashMap::new(),
            error: None,
            status: "Open a workspace to get started".into(),
            folder_picker: None,
            modal: None,
            discard_on_exit: false,
            focus_editor: false,
            pending_raw_jump: None,
            http_worker: None,
            sending_block: None,
            response: ResponseView::default(),
            response_identity: None,
            panel_cache: PanelResponseCache::default(),
            panel_generation: 0,
            dark: prefs.dark,
            styled: false,
            split,
            doc_cache: None,
            known_vars_cache: None,
            known_vars_seq: 0,
            variables_cache: None,
        };
        if let Some(path) = initial_workspace {
            let result = app.open_workspace(&path);
            app.report(result, "Workspace opened");
        } else if let Some(last) = app.state.last_workspace().map(Path::to_path_buf)
            && app.open_workspace(&last).is_ok()
        {
            app.status = "Restored last workspace".into();
        }
        if app.error.is_none()
            && let Some(warning) = load_warning
        {
            app.error = Some(warning);
        }
        app
    }

    #[cfg(test)]
    pub(crate) fn finder(&self) -> Option<&FileFinder> {
        match &self.modal {
            Some(ActiveModal::Finder(finder)) => Some(finder),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn finder_mut(&mut self) -> Option<&mut FileFinder> {
        match &mut self.modal {
            Some(ActiveModal::Finder(finder)) => Some(finder),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn file_dialog(&self) -> Option<&FileDialog> {
        match &self.modal {
            Some(ActiveModal::FileDialog(dialog)) => Some(dialog),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn import_dialog(&self) -> Option<&crate::import_dialog::ImportDialog> {
        match &self.modal {
            Some(ActiveModal::Import(dialog)) => Some(dialog),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn has_open_path_modal(&self) -> bool {
        matches!(self.modal, Some(ActiveModal::OpenPath(_)))
    }

    /// Returns the paired `.http` path when the open buffer is a `.http.js` sidecar whose
    /// paired `.http` file exists inside the workspace.
    pub(super) fn paired_http_for_open_sidecar(&self) -> Option<PathBuf> {
        let root = self.workspace.root()?;
        let buffer = self.workspace.buffer()?;
        let http_path = discover::http_path_for_sidecar(&buffer.path)?;
        matches!(
            fs_safe::resolve_regular_no_symlinks(root, &http_path),
            Ok(Some(_))
        )
        .then_some(http_path)
    }

    pub(super) fn cancel_in_flight(&mut self) {
        let Some(worker) = self.http_worker.take() else {
            return;
        };
        worker.cancel.store(true, Ordering::Relaxed);
        self.sending_block = None;
        if self.response.pending {
            self.response.pending = false;
        }
        self.error = None;
        self.status = "Request cancelled".into();
    }

    pub(super) fn jump_to_script_location(&mut self, location: ScriptLocation) {
        let preserved_identity = self.response_identity.clone();
        let target_path = PathBuf::from(&location.file);
        if let Err(error) = self.open_file(&target_path) {
            self.error = Some(format!("{error:#}"));
            return;
        }
        let target_line = location.line.saturating_sub(1);
        let char_index = self
            .workspace
            .buffer()
            .map(|buf| line_start_char_index(&buf.text, target_line))
            .unwrap_or(0);
        self.workspace.set_cursor_index(char_index);
        self.pending_raw_jump = Some(RawJump {
            path: target_path,
            char_index,
            line: target_line,
        });
        self.focus_editor = true;
        // Keep the paired `.http` response / Scripts report visible while fixing the error.
        self.response_identity = preserved_identity;
        self.response.tab = ResponseTab::Scripts;
        self.status = format!("Jumped to {location}");
    }

    fn report<T>(&mut self, result: Result<T>, success: &str) {
        match result {
            Ok(_) => {
                self.error = None;
                self.status = success.into();
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn flush_state(&mut self) {
        if let Err(error) = self.state.flush()
            && self.error.is_none()
        {
            self.error = Some(format!("Could not save state: {error:#}"));
        }
    }

    fn persist_ui_preferences(&mut self) {
        let prefs = UiPreferences {
            dark: self.dark,
            split: match self.split {
                SplitDirection::Horizontal => SplitPreference::Horizontal,
                SplitDirection::Vertical => SplitPreference::Vertical,
            },
            sidebar_open: self.sidebar_open,
            editor_mode: match self.cards.mode {
                EditorViewMode::Cards => EditorModePreference::Cards,
                EditorViewMode::Raw => EditorModePreference::Raw,
            },
        };
        if self.state.set_ui_preferences(prefs) {
            self.flush_state();
        }
    }

    fn cached_document(&mut self) -> Option<Arc<parser::Document>> {
        let buffer = self.workspace.buffer()?;
        if buffer.syntax_kind() != SyntaxKind::Http {
            return None;
        }
        let rev = buffer.revision();
        if let Some(cached) = &self.doc_cache
            && cached.buffer_revision == rev
            && cached.path == buffer.path
        {
            return Some(Arc::clone(&cached.doc));
        }
        let doc = Arc::new(parser::parse_document(&buffer.text));
        self.doc_cache = Some(CachedDocument {
            path: buffer.path.clone(),
            buffer_revision: rev,
            doc: Arc::clone(&doc),
            reconciled: false,
        });
        Some(doc)
    }

    fn ensure_reconciled_document(&mut self) -> Option<Arc<parser::Document>> {
        let doc = self.cached_document()?;
        if let Some(cached) = &mut self.doc_cache
            && !cached.reconciled
        {
            self.state.reconcile_file(&cached.path, &doc);
            cached.reconciled = true;
        }
        Some(doc)
    }

    fn cached_known_variables(&mut self) -> (Option<Arc<BTreeSet<String>>>, u64) {
        let Some(buffer) = self.workspace.buffer() else {
            return (None, 0);
        };
        let buffer_rev = buffer.revision();
        let env_rev = self.workspace.env_names_revision();
        if let Some(cached) = &self.known_vars_cache
            && cached.buffer_revision == buffer_rev
            && cached.env_revision == env_rev
            && cached.path == buffer.path
        {
            return (cached.known.clone(), cached.revision);
        }
        let known = editor::known_variables(&buffer.text, self.workspace.env_names()).map(Arc::new);
        self.known_vars_seq = self.known_vars_seq.wrapping_add(1);
        let rev = self.known_vars_seq;
        self.known_vars_cache = Some(CachedKnownVars {
            path: buffer.path.clone(),
            buffer_revision: buffer_rev,
            env_revision: env_rev,
            known: known.clone(),
            revision: rev,
        });
        (known, rev)
    }

    /// Load the layered variable values used by hover inspection. Cached per buffer
    /// revision, environment/overlay revision, and file path so typing only re-reads
    /// env files when a value may have changed.
    fn cached_variables(&mut self) -> Option<Arc<env::Variables>> {
        let root = self.workspace.root()?.to_path_buf();
        let buffer = self
            .workspace
            .buffer()
            .filter(|buffer| buffer.syntax_kind() == SyntaxKind::Http)?;
        let buffer_rev = buffer.revision();
        let env_rev = self.workspace.env_names_revision();
        if let Some(cached) = &self.variables_cache
            && cached.buffer_revision == buffer_rev
            && cached.env_revision == env_rev
            && cached.path == buffer.path
        {
            return cached.variables.clone();
        }
        let variables = env::Variables::load_with_overlay(
            &root,
            self.workspace.selected_environment(),
            &buffer.text,
            self.workspace.script_vars().as_values_ref(),
        )
        .ok()
        .map(Arc::new);
        self.variables_cache = Some(CachedVariables {
            path: buffer.path.clone(),
            buffer_revision: buffer_rev,
            env_revision: env_rev,
            variables: variables.clone(),
        });
        variables
    }

    fn reconcile_active_buffer(&mut self) {
        let renamed = if let Some(buffer) = self.workspace.buffer_mut()
            && buffer.syntax_kind() == SyntaxKind::Http
        {
            let idx = self
                .cards
                .commit_active_rename(&buffer.path, &mut buffer.text);
            if idx.is_some() {
                buffer.mark_modified();
            }
            idx
        } else {
            None
        };
        if let Some(doc) = self.cached_document() {
            if let Some(index) = renamed
                && let Some(block) = doc.blocks.get(index)
                && let Some(path) = self.workspace.buffer().map(|b| b.path.clone())
            {
                self.state.on_block_renamed(&path, index, block);
            }
            if let Some(cached) = &mut self.doc_cache
                && !cached.reconciled
            {
                self.state.reconcile_file(&cached.path, &doc);
                cached.reconciled = true;
            }
        }
    }

    /// Unified file-open flow shared by Explorer clicks and the Quick Finder.
    fn open_file(&mut self, path: &Path) -> Result<()> {
        self.reconcile_active_buffer();
        self.workspace.select(path)?;
        self.cards.on_file_opened(path);
        self.pending_raw_jump = None;
        self.reconcile_active_buffer();
        self.focus_editor = true;
        self.flush_state();
        Ok(())
    }

    fn active_pinned_target(&mut self) -> Option<(PathBuf, usize)> {
        if self.state.pins().is_empty() {
            return None;
        }
        let (path, is_http, cursor) = {
            let buffer = self.workspace.buffer()?;
            (
                buffer.path.clone(),
                buffer.syntax_kind() == SyntaxKind::Http,
                self.workspace.cursor_index(),
            )
        };
        if !is_http || !self.state.pins().iter().any(|pin| pin.path == path) {
            return None;
        }
        let block_index =
            if self.cards.mode == EditorViewMode::Cards && !self.cards.is_raw_fallback(&path) {
                self.cards.active_block(&path)?
            } else {
                let doc = self.cached_document()?;
                let buffer = self.workspace.buffer()?;
                let line = parser::cursor_line(&buffer.text, cursor);
                doc.blocks
                    .iter()
                    .position(|block| block.lines.contains(&line))?
            };
        Some((path, block_index))
    }

    fn save(&mut self) {
        self.reconcile_active_buffer();
        let result = self.workspace.save();
        self.report(result, "Saved");
        self.flush_state();
    }

    /// Identity of the request block at `block_index`, or of the block under the cursor
    /// when `block_index` is `None`. `None` when no `.http` block is selected.
    fn request_identity(&mut self, block_index: Option<usize>) -> Option<RequestIdentity> {
        let path = self
            .workspace
            .buffer()
            .filter(|buffer| buffer.syntax_kind() == SyntaxKind::Http)?
            .path
            .clone();
        let doc = self.cached_document()?;
        let index = match block_index {
            Some(index) => index,
            None => {
                let buffer = self.workspace.buffer()?;
                let line = parser::cursor_line(&buffer.text, self.workspace.cursor_index());
                doc.blocks
                    .iter()
                    .position(|block| block.lines.contains(&line))?
            }
        };
        let block = doc.blocks.get(index)?;
        self.last_http_block
            .insert(path.clone(), (index, block.name.clone()));
        let block_key = match &block.request_id {
            Some(id) => BlockKey::Named(id.clone()),
            None => BlockKey::Position(self.cards.stable_block_id(&path, index)),
        };
        Some(RequestIdentity {
            key: ResponseKey {
                path,
                block: block_key,
            },
            signature: response_cache::block_signature(block),
        })
    }

    /// Identity of the request the editor currently points at: the active card in Cards
    /// view, the block under the cursor in Raw view, or (when editing a `.http.js` sidecar)
    /// the currently displayed request if it belongs to the paired `.http` file.
    fn active_request_identity(&mut self) -> Option<RequestIdentity> {
        let (path, is_http) = {
            let buffer = self.workspace.buffer()?;
            (
                buffer.path.clone(),
                buffer.syntax_kind() == SyntaxKind::Http,
            )
        };
        if !is_http {
            if let Some(http_path) = self.paired_http_for_open_sidecar()
                && self
                    .response_identity
                    .as_ref()
                    .is_some_and(|shown| shown.key.path == http_path)
            {
                return self.response_identity.clone();
            }
            return None;
        }
        if self.cards.mode == EditorViewMode::Cards && !self.cards.is_raw_fallback(&path) {
            let index = self.cards.active_block(&path)?;
            self.request_identity(Some(index))
        } else {
            self.request_identity(None)
        }
    }

    /// Keep the response panel in step with the active request: stash the state of the
    /// request being left and restore whatever was cached for the request being entered.
    fn sync_response_panel(&mut self) {
        let active = self.active_request_identity();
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

    /// Whether the panel is already showing `identity`.
    fn is_displaying(&self, identity: Option<&RequestIdentity>) -> bool {
        self.response_identity.as_ref().map(|shown| &shown.key)
            == identity.map(|identity| &identity.key)
    }

    /// Show `identity` in the panel, stashing the displayed request's response and
    /// restoring whatever was cached for the request being entered.
    fn switch_response_panel(&mut self, identity: Option<RequestIdentity>) {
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

    /// Move a completed response (or script report) into the session cache before switching away.
    fn stash_displayed_response(&mut self) {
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

    /// Forget every cached response (workspace or environment switch). In-flight
    /// responses from the previous context are discarded when they arrive.
    fn reset_response_panel(&mut self) {
        self.panel_generation = self.panel_generation.wrapping_add(1);
        self.panel_cache.clear();
        self.response_identity = None;
        self.response.load_state(ResponseState::default());
    }

    /// Follow a renamed file in the displayed and in-flight request identities.
    fn retarget_response_path(&mut self, old: &Path, new: &Path) {
        for identity in self.response_identity.iter_mut().chain(
            self.http_worker
                .iter_mut()
                .filter_map(|worker| worker.identity.as_mut()),
        ) {
            if identity.key.path == old {
                identity.key.path = new.to_path_buf();
            }
        }
    }

    /// Follow a renamed folder in the displayed and in-flight request identities.
    fn retarget_response_dir(&mut self, old: &Path, new: &Path) {
        for identity in self.response_identity.iter_mut().chain(
            self.http_worker
                .iter_mut()
                .filter_map(|worker| worker.identity.as_mut()),
        ) {
            if let Ok(rest) = identity.key.path.strip_prefix(old) {
                identity.key.path = new.join(rest);
            }
        }
    }

    /// Drop panel state for a deleted file (`is_dir` → every file under it), including a
    /// response that is still in flight.
    fn forget_response_path(&mut self, path: &Path, is_dir: bool) {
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
        if let Some(worker) = &mut self.http_worker
            && worker
                .identity
                .as_ref()
                .is_some_and(|identity| matches(&identity.key.path))
        {
            worker.identity = None;
            worker.discarded = true;
        }
    }

    fn open_workspace(&mut self, path: &Path) -> Result<()> {
        self.reconcile_active_buffer();
        self.workspace.open(path)?;
        self.cards.clear();
        self.explorer_ui.reset();
        self.last_http_block.clear();
        self.doc_cache = None;
        self.known_vars_cache = None;
        self.variables_cache = None;
        self.pending_raw_jump = None;
        self.sending_block = None;
        self.reset_response_panel();
        self.modal = None;
        self.focus_editor = false;
        if let Some(root) = self.workspace.root()
            && let Err(error) = self.state.open_workspace(root)
        {
            self.error = Some(format!("Could not save state: {error:#}"));
        }
        Ok(())
    }

    fn handle_pin_sidebar_action(&mut self, action: PinSidebarAction) {
        match action {
            PinSidebarAction::Unpin(index) => {
                if self.state.unpin_at(index) {
                    self.status = "Request unpinned".into();
                    self.flush_state();
                }
            }
            PinSidebarAction::MoveUp(index) => {
                if self.state.move_up(index) {
                    self.flush_state();
                }
            }
            PinSidebarAction::MoveDown(index) => {
                if self.state.move_down(index) {
                    self.flush_state();
                }
            }
            PinSidebarAction::Jump(index) => {
                let Some(pin) = self.state.pins().get(index).cloned() else {
                    return;
                };
                self.reconcile_active_buffer();
                if let Err(error) = self.workspace.select(&pin.path) {
                    self.error = Some(format!("{error:#}"));
                    return;
                }
                let Some(buffer) = self.workspace.buffer() else {
                    return;
                };
                let is_http = buffer.syntax_kind() == SyntaxKind::Http;
                let doc = parser::parse_document(&buffer.text);
                let Some(block_index) = self.state.resolve_for_jump(index, &doc) else {
                    self.error = Some(format!(
                        "Pinned request \"{}\" no longer exists in {}",
                        pin.name,
                        pin.path.display()
                    ));
                    return;
                };
                let block = &doc.blocks[block_index];
                let char_index = buffer.text[..block.bytes.start].chars().count();
                let target_line = block.lines.start;
                let path = buffer.path.clone();
                let block_name = block.name.clone();

                self.workspace.set_cursor_index(char_index);
                self.cards.on_file_opened(&path);
                if is_http && self.cards.mode == EditorViewMode::Cards {
                    self.cards.jump_to_block(&path, block_index, block);
                    self.pending_raw_jump = None;
                    self.focus_editor = false;
                } else {
                    self.pending_raw_jump = Some(RawJump {
                        path,
                        char_index,
                        line: target_line,
                    });
                    self.focus_editor = true;
                }
                self.error = None;
                self.status = format!("Jumped to {block_name}");
                self.flush_state();
            }
        }
    }

    fn toggle_finder(&mut self) {
        if matches!(self.modal, Some(ActiveModal::Finder(_))) {
            self.modal = None;
            self.focus_editor = true;
            return;
        }
        let result = self
            .workspace
            .root()
            .context("Open a workspace first")
            .map(|_| ())
            .and_then(|_| self.workspace.refresh());
        match result {
            Ok(()) => {
                self.modal = Some(ActiveModal::Finder(Box::new(FileFinder::new(
                    explorer::file_paths(self.workspace.tree()),
                ))));
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn explorer_action(&mut self, action: explorer::Action) {
        let deleting = matches!(
            &action,
            explorer::Action::Delete(_) | explorer::Action::DeleteDir(_)
        );
        match action {
            explorer::Action::Open(path) => {
                let result = self.open_file(&path);
                if result.is_err() {
                    self.focus_editor = false;
                }
                self.report(result, "File opened · previous buffer saved");
            }
            explorer::Action::Create(parent) => {
                self.modal = Some(ActiveModal::FileDialog(FileDialog::create(&parent)));
            }
            explorer::Action::CreateDir(parent) => {
                self.modal = Some(ActiveModal::FileDialog(FileDialog::create_dir(&parent)));
            }
            explorer::Action::Rename(path) | explorer::Action::Delete(path) => {
                match self.workspace.prepare_file_action(&path) {
                    Ok(ticket) => {
                        let sidecar_notice = self
                            .workspace
                            .root()
                            .filter(|root| {
                                SyntaxKind::for_path(&path) == SyntaxKind::Http
                                    && discover::has_sidecar(root, &path)
                            })
                            .map(|_| {
                                let sidecar = discover::sidecar_path(&path);
                                let verb = if deleting { "deleted" } else { "renamed" };
                                format!(
                                    "Note: paired script {} will not be {verb} automatically.",
                                    sidecar.display()
                                )
                            });
                        let dialog = if deleting {
                            FileDialog::delete(ticket)
                        } else {
                            FileDialog::rename(ticket)
                        }
                        .with_sidecar_notice(sidecar_notice);
                        self.modal = Some(ActiveModal::FileDialog(dialog));
                    }
                    Err(error) => self.error = Some(format!("{error:#}")),
                }
            }
            explorer::Action::RenameDir(path) | explorer::Action::DeleteDir(path) => {
                match self.workspace.prepare_dir_action(&path) {
                    Ok(ticket) => {
                        let dialog = if deleting {
                            FileDialog::delete_dir(ticket)
                        } else {
                            FileDialog::rename_dir(ticket)
                        };
                        self.modal = Some(ActiveModal::FileDialog(dialog));
                    }
                    Err(error) => self.error = Some(format!("{error:#}")),
                }
            }
        }
    }

    fn pick_folder(&mut self, ctx: &egui::Context) {
        if self.folder_picker.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let directory = self.workspace.root().map(Path::to_path_buf);
        let ctx = ctx.clone();
        self.folder_picker = Some(receiver);
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new().set_title("Open Posterman workspace");
            if let Some(directory) = directory {
                dialog = dialog.set_directory(directory);
            }
            let _ = sender.send(dialog.pick_folder());
            ctx.request_repaint();
        });
    }

    fn poll_folder_picker(&mut self) {
        let Some(receiver) = &self.folder_picker else {
            return;
        };
        match receiver.try_recv() {
            Ok(path) => {
                self.folder_picker = None;
                if let Some(path) = path {
                    let result = self.open_workspace(&path);
                    self.report(result, "Workspace opened");
                } else {
                    self.status = "Folder selection canceled or unavailable · use Open path… if no dialog appeared".into();
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.folder_picker = None;
                self.error = Some("The folder picker stopped unexpectedly".into());
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    fn launch_prepared_request(&mut self, ctx: &egui::Context, pending: PendingTrustRequest) {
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
        let selected_environment = pending.prepared.selected_environment.clone();
        let file_path = pending.prepared.file_path.clone();
        let request_id = pending.prepared.request_id.clone();
        let request_name = pending.prepared.name.clone();
        match script::spawn(pending.prepared, Arc::clone(&cancel), move || {
            repaint_ctx.request_repaint()
        }) {
            Ok(receiver) => {
                if !self.is_displaying(pending.identity.as_ref()) {
                    self.switch_response_panel(pending.identity.clone());
                }
                self.response.begin(full_origin.clone());
                self.response_identity = pending.identity.clone();
                self.http_worker = Some(InFlightRequest {
                    receiver,
                    cancel,
                    workspace_root,
                    selected_environment,
                    file_path,
                    request_id,
                    origin_prefix: pending.origin_prefix,
                    request_name,
                    environment_label: pending.environment_label,
                    origin: full_origin,
                    identity: pending.identity,
                    generation: self.panel_generation,
                    discarded: false,
                });
                self.sending_block = pending
                    .block_index
                    .zip(pending.buffer_path)
                    .map(|(idx, path)| (path, idx));
                self.error = None;
                self.status = "Sending request…".into();
            }
            Err(error) => {
                let message = format!("{error:#}");
                self.error = Some(message.clone());
                if !self.is_displaying(pending.identity.as_ref()) {
                    self.switch_response_panel(pending.identity);
                }
                self.response
                    .set_pre_send_error(pending.origin_prefix, message);
                self.status = "Request not sent".into();
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn start_request(&mut self, ctx: &egui::Context, block_index: Option<usize>) {
        if self.http_worker.is_some() {
            return;
        }
        self.reconcile_active_buffer();

        // Support in-place re-run when editing a `.http.js` sidecar (autosaves the script first).
        if block_index.is_none()
            && let Some(http_path) = self.paired_http_for_open_sidecar()
        {
            self.start_paired_http_request(ctx, http_path);
            return;
        }

        let identity = self.request_identity(block_index);
        let origin_prefix = match (self.workspace.root(), self.workspace.buffer()) {
            (Some(root), Some(buffer)) => format!("{} · {}", root.display(), buffer.path.display()),
            _ => "No selected request".into(),
        };
        let buffer_path = self.workspace.buffer().map(|buffer| buffer.path.clone());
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
                let pending = PendingTrustRequest {
                    prepared,
                    identity,
                    origin_prefix,
                    environment_label: env_label,
                    block_index,
                    buffer_path,
                };
                if pending.prepared.script.is_some()
                    && !self
                        .state
                        .is_workspace_trusted(&pending.prepared.workspace_root)
                {
                    self.modal = Some(ActiveModal::TrustScripts(Box::new(pending)));
                    ctx.request_repaint();
                    return;
                }
                self.launch_prepared_request(ctx, pending);
            }
            Err(error) => {
                let message = format!("{error:#}");
                self.error = Some(message.clone());
                // Show the failure on the request it belongs to, not on whichever request
                // happens to be displayed.
                if !self.is_displaying(identity.as_ref()) {
                    self.switch_response_panel(identity);
                }
                self.response.set_pre_send_error(origin_prefix, message);
                self.status = "Request not sent".into();
                ctx.request_repaint();
            }
        }
    }

    fn start_paired_http_request(&mut self, ctx: &egui::Context, http_path: PathBuf) {
        let Some(root) = self.workspace.root().map(Path::to_path_buf) else {
            return;
        };
        let origin_prefix = format!("{} · {}", root.display(), http_path.display());
        let env_label = self.workspace.environment_label();
        let target_index = self
            .last_http_block
            .get(&http_path)
            .map(|(idx, _)| *idx)
            .unwrap_or(0);

        let prepared_with_identity =
            (|| -> Result<(workspace::PreparedRequest, Option<RequestIdentity>, usize)> {
                // Autosave the edited `.http.js` sidecar before loading it for execution.
                self.workspace.save()?;
                let full_http = fs_safe::resolve_existing_in_workspace(&root, &http_path)?;
                let source = fs_safe::read_utf8_bounded(
                    &full_http,
                    fs_safe::MAX_TEXT_FILE_BYTES,
                    &http_path.display().to_string(),
                    "8 MiB editable text file limit",
                )?;
                let mut chosen_index = 0usize;
                let mut chosen_identity = None;
                let prepared = workspace::prepare_request_from_source(
                    &root,
                    self.workspace.selected_environment(),
                    &http_path,
                    &source,
                    self.workspace.cached_responses(),
                    self.workspace.script_vars(),
                    self.scripts_enabled,
                    |_text, blocks| {
                        let (idx, block) = blocks
                            .get(target_index)
                            .map(|b| (target_index, b))
                            .or_else(|| blocks.first().map(|b| (0, b)))
                            .context("No request found in paired .http file")?;
                        chosen_index = idx;
                        let block_key = match &block.request_id {
                            Some(id) => BlockKey::Named(id.clone()),
                            None => BlockKey::Position(self.cards.stable_block_id(&http_path, idx)),
                        };
                        chosen_identity = Some(RequestIdentity {
                            key: ResponseKey {
                                path: http_path.clone(),
                                block: block_key,
                            },
                            signature: response_cache::block_signature(block),
                        });
                        Ok(block)
                    },
                )?;
                Ok((prepared, chosen_identity, chosen_index))
            })();

        match prepared_with_identity {
            Ok((prepared, identity, chosen_index)) => {
                self.last_http_block
                    .insert(http_path.clone(), (chosen_index, prepared.name.clone()));
                let pending = PendingTrustRequest {
                    prepared,
                    identity,
                    origin_prefix,
                    environment_label: env_label,
                    block_index: Some(chosen_index),
                    buffer_path: Some(http_path),
                };
                if pending.prepared.script.is_some()
                    && !self
                        .state
                        .is_workspace_trusted(&pending.prepared.workspace_root)
                {
                    self.modal = Some(ActiveModal::TrustScripts(Box::new(pending)));
                    ctx.request_repaint();
                    return;
                }
                self.launch_prepared_request(ctx, pending);
            }
            Err(error) => {
                let message = format!("{error:#}");
                self.error = Some(message.clone());
                self.response.set_pre_send_error(origin_prefix, message);
                self.status = "Request not sent".into();
                ctx.request_repaint();
            }
        }
    }

    fn poll_http_worker(&mut self) {
        let Some(in_flight) = &self.http_worker else {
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
            },
        };
        let in_flight = self.http_worker.take().unwrap();
        self.sending_block = None;
        if in_flight.discarded {
            self.status = "Response discarded · request was deleted".into();
            return;
        }
        if in_flight.generation != self.panel_generation {
            self.status = "Response discarded · workspace or environment changed".into();
            return;
        }

        // Apply script overlay only when workspace and environment still match the send snapshot.
        if !outcome.overlay.is_empty()
            && let Err(err) = self.workspace.apply_script_overlay(
                &in_flight.workspace_root,
                in_flight.selected_environment.as_deref(),
                &outcome.overlay,
            )
        {
            self.error = Some(format!("Could not apply script variables: {err:#}"));
        }

        let mut cached_as = None;
        if let Ok(response) = &outcome.response
            && let Some(request_id) = in_flight.request_id
            && self.workspace.record_named_response(
                &in_flight.workspace_root,
                in_flight.selected_environment.as_deref(),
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

        self.status = format_outcome_status(
            &outcome.response,
            outcome.report.as_ref(),
            cached_as.as_deref(),
        );

        let displayed = self
            .response_identity
            .as_ref()
            .map(|identity| &identity.key)
            == in_flight.identity.as_ref().map(|identity| &identity.key);
        match in_flight.identity {
            // The user navigated to another request while this one was in flight: keep the
            // result for the request it belongs to instead of overwriting the panel.
            Some(identity) if !displayed => {
                let mut state = ResponseState::default();
                state.begin(final_origin);
                state.finish_with_script(outcome.response, outcome.report);
                state.cached_as = cached_as;
                self.panel_cache.insert(identity, state);
            }
            _ => {
                self.response.origin = final_origin;
                self.response
                    .finish_with_script(outcome.response, outcome.report);
                self.response.cached_as = cached_as;
            }
        }
    }

    fn handle_shortcuts_and_close(&mut self, ctx: &egui::Context) -> bool {
        let non_finder_modal =
            self.modal.is_some() && !matches!(self.modal, Some(ActiveModal::Finder(_)));
        if !non_finder_modal
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::P))
        {
            self.toggle_finder();
        }
        let modal_open = self.modal.is_some();
        let send_requested = !modal_open
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));

        if ctx.input(|input| input.viewport().close_requested()) && !self.discard_on_exit {
            self.reconcile_active_buffer();
            if let Err(error) = self.workspace.save() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.error = Some(format!("{error:#}"));
                self.modal = Some(ActiveModal::CloseFailed);
            }
        }

        if !modal_open
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::S))
        {
            self.save();
        }
        if !modal_open
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::O))
        {
            self.pick_folder(ctx);
        }
        if !modal_open
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::B))
        {
            self.sidebar_open = !self.sidebar_open;
            self.persist_ui_preferences();
        }
        send_requested
    }

    fn show(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !self.styled {
            crate::icons::install(&ctx);
            theme::apply(&ctx, self.dark);
            self.styled = true;
        }
        let p = Palette::of(&ctx);
        self.poll_folder_picker();
        self.poll_http_worker();

        let mut send_requested = self.handle_shortcuts_and_close(&ctx);
        let modal_open = self.modal.is_some();
        let buffer_dirty = self
            .workspace
            .buffer()
            .is_some_and(EditorBuffer::is_dirty_cached);

        self.show_toolbar(ui, &ctx, modal_open, buffer_dirty, &mut send_requested, &p);
        self.show_status_bar(ui, buffer_dirty, &p);
        self.show_sidebar(ui, &ctx, modal_open, buffer_dirty, &p);
        self.sync_response_panel();
        self.show_response_panel(ui, modal_open, &p);
        let card_send_index = self.show_editor_panel(ui, &ctx, modal_open, &p);

        // Consume Ctrl+Enter before TextEdit, but send after rendering so the cursor
        // and buffer are current. A toolbar click uses the editor's remembered cursor
        // or the active request card in Cards view.
        if let Some(index) = card_send_index {
            self.start_request(&ctx, Some(index));
        } else if send_requested {
            let block_index = self
                .workspace
                .buffer()
                .filter(|buffer| {
                    buffer.syntax_kind() == SyntaxKind::Http
                        && self.cards.mode == EditorViewMode::Cards
                        && !self.cards.is_raw_fallback(&buffer.path)
                })
                .and_then(|buffer| self.cards.active_block(&buffer.path));
            self.start_request(&ctx, block_index);
        }

        self.show_active_modal(&ctx);
    }
}

fn line_start_char_index(text: &str, target_line: usize) -> usize {
    if target_line == 0 {
        return 0;
    }
    let mut line = 0usize;
    let mut chars = 0usize;
    for ch in text.chars() {
        chars += 1;
        if ch == '\n' {
            line += 1;
            if line == target_line {
                return chars;
            }
        }
    }
    chars
}

fn format_outcome_status(
    response: &Result<posterman_core::http::HttpResponse>,
    report: Option<&posterman_core::script::HookReport>,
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

impl eframe::App for PostermanApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.reconcile_active_buffer();
        let _ = self.state.flush();
        if !self.discard_on_exit
            && let Err(error) = self.workspace.save()
        {
            eprintln!("Could not save on exit: {error:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_dialog::FileOperation;
    use std::fs;

    fn workspace() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.http"), "GET /a\n").unwrap();
        fs::write(dir.path().join("b.http"), "GET /b\n").unwrap();
        let mut workspace = Workspace::default();
        workspace.open(dir.path()).unwrap();
        workspace.select(Path::new("a.http")).unwrap();
        (dir, workspace)
    }

    fn key_input(key: egui::Key) -> egui::RawInput {
        egui::RawInput {
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn save_failure_prevents_spawning_http_worker() {
        let (dir, mut workspace) = workspace();
        workspace.buffer_mut().unwrap().text = "GET http://127.0.0.1:1/never".into();
        fs::write(dir.path().join("a.http"), "external edit").unwrap();
        let mut app = PostermanApp::new(None);
        app.workspace = workspace;
        app.start_request(&egui::Context::default(), None);
        assert!(app.http_worker.is_none());
        assert!(!app.response.pending);
        assert!(app.error.as_ref().unwrap().contains("changed outside"));
        assert!(app.workspace.buffer().unwrap().is_dirty());
    }

    #[test]
    fn finder_opens_selected_file_and_autosaves_previous_buffer() {
        let (dir, workspace) = workspace();
        let mut app = PostermanApp::new(None);
        app.workspace = workspace;
        app.workspace.buffer_mut().unwrap().text = "POST /saved-by-finder\n".into();
        app.toggle_finder();
        app.finder_mut().unwrap().set_query("b.http".into());
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            app.show_active_modal(ui.ctx())
        })
        .textures_delta
        .clear();
        ctx.run_ui(key_input(egui::Key::Enter), |ui| {
            app.show_active_modal(ui.ctx())
        })
        .textures_delta
        .clear();
        assert!(app.finder().is_none());
        assert_eq!(app.workspace.buffer().unwrap().path, Path::new("b.http"));
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            "POST /saved-by-finder\n"
        );
    }

    #[test]
    fn cancelling_finder_preserves_unsaved_buffer_and_does_not_write() {
        let (dir, workspace) = workspace();
        let mut app = PostermanApp::new(None);
        app.workspace = workspace;
        app.workspace.buffer_mut().unwrap().text = "POST /unsaved\n".into();
        app.toggle_finder();
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            app.show_active_modal(ui.ctx())
        })
        .textures_delta
        .clear();
        ctx.run_ui(key_input(egui::Key::Escape), |ui| {
            app.show_active_modal(ui.ctx())
        })
        .textures_delta
        .clear();
        assert!(app.finder().is_none());
        assert_eq!(app.workspace.buffer().unwrap().text, "POST /unsaved\n");
        assert!(app.workspace.buffer().unwrap().is_dirty());
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            "GET /a\n"
        );
    }

    #[test]
    fn finder_save_failure_keeps_dialog_and_buffer_intact() {
        let (dir, workspace) = workspace();
        let mut app = PostermanApp::new(None);
        app.workspace = workspace;
        app.workspace.buffer_mut().unwrap().text = "POST /mine\n".into();
        fs::write(dir.path().join("a.http"), "external").unwrap();
        app.toggle_finder();
        app.finder_mut().unwrap().set_query("b.http".into());
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            app.show_active_modal(ui.ctx())
        })
        .textures_delta
        .clear();
        ctx.run_ui(key_input(egui::Key::Enter), |ui| {
            app.show_active_modal(ui.ctx())
        })
        .textures_delta
        .clear();
        assert!(
            app.finder()
                .unwrap()
                .error
                .as_ref()
                .unwrap()
                .contains("changed outside")
        );
        assert_eq!(app.workspace.buffer().unwrap().path, Path::new("a.http"));
        assert_eq!(app.workspace.buffer().unwrap().text, "POST /mine\n");
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            "external"
        );
    }

    #[test]
    fn finder_uses_visible_tree_and_stale_or_binary_results_keep_the_buffer() {
        let (dir, workspace) = workspace();
        fs::write(dir.path().join(".gitignore"), "ignored.http\n").unwrap();
        fs::write(dir.path().join("ignored.http"), "GET /ignored").unwrap();
        fs::write(dir.path().join("binary.bin"), [0, 255]).unwrap();
        let mut app = PostermanApp::new(None);
        app.workspace = workspace;
        app.toggle_finder();
        app.finder_mut().unwrap().set_query("ignored".into());
        assert!(app.finder().unwrap().selected_path().is_none());
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            app.show_active_modal(ui.ctx())
        })
        .textures_delta
        .clear();
        for query in ["binary.bin", "b.http"] {
            if query == "b.http" {
                fs::remove_file(dir.path().join("b.http")).unwrap();
            }
            app.finder_mut().unwrap().set_query(query.into());
            ctx.run_ui(key_input(egui::Key::Enter), |ui| {
                app.show_active_modal(ui.ctx())
            })
            .textures_delta
            .clear();
            assert!(app.finder().unwrap().error.is_some());
            assert_eq!(app.workspace.buffer().unwrap().path, Path::new("a.http"));
        }
    }

    #[test]
    fn confirmation_cancellation_saves_but_does_not_delete() {
        let (dir, workspace) = workspace();
        let mut app = PostermanApp::new(None);
        app.workspace = workspace;
        app.workspace.buffer_mut().unwrap().text = "POST /saved-before-confirm\n".into();
        app.explorer_action(explorer::Action::Delete(PathBuf::from("a.http")));
        assert!(app.file_dialog().is_some());
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            app.show_active_modal(ui.ctx())
        })
        .textures_delta
        .clear();
        ctx.run_ui(key_input(egui::Key::Escape), |ui| {
            app.show_active_modal(ui.ctx())
        })
        .textures_delta
        .clear();
        assert!(app.file_dialog().is_none());
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            "POST /saved-before-confirm\n"
        );
        assert_eq!(app.workspace.buffer().unwrap().path, Path::new("a.http"));
    }

    #[test]
    fn clean_external_changes_block_rename_and_delete_dialogs() {
        let (dir, workspace) = workspace();
        let mut app = PostermanApp::new(None);
        app.workspace = workspace;
        fs::write(dir.path().join("a.http"), "external").unwrap();
        for action in [
            explorer::Action::Rename(PathBuf::from("a.http")),
            explorer::Action::Delete(PathBuf::from("a.http")),
        ] {
            app.explorer_action(action);
            assert!(app.file_dialog().is_none());
            assert!(app.error.as_ref().unwrap().contains("changed outside"));
        }
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            "external"
        );
    }

    #[test]
    fn file_dialogs_do_not_open_if_autosave_fails() {
        let (dir, workspace) = workspace();
        let mut app = PostermanApp::new(None);
        app.workspace = workspace;
        app.workspace.buffer_mut().unwrap().text = "POST /mine".into();
        fs::write(dir.path().join("a.http"), "external").unwrap();
        app.explorer_action(explorer::Action::Delete(PathBuf::from("b.http")));
        assert!(app.file_dialog().is_none());
        assert!(dir.path().join("b.http").exists());
        assert!(app.workspace.buffer().unwrap().is_dirty());
    }

    #[test]
    fn workspace_switch_closes_navigation_and_stale_ticket_cannot_touch_new_workspace() {
        let (dir, workspace) = workspace();
        let mut app = PostermanApp::new(None);
        app.workspace = workspace;
        let ticket = app
            .workspace
            .prepare_file_action(Path::new("a.http"))
            .unwrap();
        app.modal = Some(ActiveModal::FileDialog(FileDialog::delete(ticket.clone())));
        let next = tempfile::tempdir().unwrap();
        fs::write(next.path().join("a.http"), "new workspace").unwrap();
        app.open_workspace(next.path()).unwrap();
        assert!(app.modal.is_none());
        assert!(app.workspace.delete_file(&ticket).is_err());
        assert_eq!(
            fs::read_to_string(next.path().join("a.http")).unwrap(),
            "new workspace"
        );
        assert!(dir.path().join("a.http").exists());
    }

    #[test]
    fn rename_and_delete_keep_in_flight_and_pending_jump_state_consistent() {
        let (_dir, workspace) = workspace();
        let mut app = PostermanApp::new(None);
        app.workspace = workspace;
        let ticket = app
            .workspace
            .prepare_file_action(Path::new("a.http"))
            .unwrap();

        let (_tx, rx) = mpsc::channel();
        app.http_worker = Some(InFlightRequest {
            receiver: rx,
            cancel: Arc::new(AtomicBool::new(false)),
            workspace_root: app.workspace.root().unwrap().to_path_buf(),
            selected_environment: None,
            file_path: PathBuf::from("a.http"),
            request_id: Some("login".into()),
            origin_prefix: "origin".into(),
            request_name: "req".into(),
            environment_label: "None".into(),
            origin: "origin".into(),
            identity: None,
            generation: 0,
            discarded: false,
        });
        app.sending_block = Some((PathBuf::from("a.http"), 0));
        app.pending_raw_jump = Some(RawJump {
            path: PathBuf::from("a.http"),
            char_index: 5,
            line: 1,
        });

        app.sync_file_operation_state(&FileOperation::Rename(ticket.clone()), Path::new("c.http"));
        assert_eq!(
            app.http_worker.as_ref().unwrap().file_path,
            Path::new("c.http")
        );
        assert_eq!(app.sending_block.as_ref().unwrap().0, Path::new("c.http"));
        assert_eq!(
            app.pending_raw_jump.as_ref().unwrap().path,
            Path::new("c.http")
        );

        let mut deleted_ticket = ticket;
        deleted_ticket.path = PathBuf::from("c.http");
        app.sync_file_operation_state(&FileOperation::Delete(deleted_ticket), Path::new("c.http"));
        assert!(app.sending_block.is_none());
        assert!(app.pending_raw_jump.is_none());
    }

    #[test]
    fn ctrl_p_opens_finder_in_full_ui_including_egui_layout_passes() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.http"), "GET /a\n").unwrap();
        fs::write(dir.path().join("b.http"), "GET /b\n").unwrap();
        let mut app = PostermanApp::new(Some(dir.path().to_path_buf()));
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| app.show(ui))
            .textures_delta
            .clear();
        let input = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::P,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            ..Default::default()
        };
        ctx.run_ui(input, |ui| app.show(ui)).textures_delta.clear();
        assert!(app.finder().is_some());
        ctx.run_ui(egui::RawInput::default(), |ui| app.show(ui))
            .textures_delta
            .clear();
        let input = egui::RawInput {
            events: vec![egui::Event::Text("b.http".into())],
            ..Default::default()
        };
        ctx.run_ui(input, |ui| app.show(ui)).textures_delta.clear();
        assert_eq!(
            app.finder().unwrap().selected_path(),
            Some(Path::new("b.http"))
        );
        ctx.run_ui(key_input(egui::Key::Enter), |ui| app.show(ui))
            .textures_delta
            .clear();
        assert!(app.finder().is_none());
        assert_eq!(app.workspace.buffer().unwrap().path, Path::new("b.http"));
        assert_eq!(app.workspace.buffer().unwrap().text, "GET /b\n");
        assert!(!app.workspace.buffer().unwrap().is_dirty());
    }
}

#[cfg(test)]
mod ui_tests;
