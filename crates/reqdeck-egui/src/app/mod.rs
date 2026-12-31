mod editor_caches;
mod modals;
mod panels;
mod request_session;
mod response_cache;

use crate::{
    cards::{BlockMutation, CardViewState, EditorViewMode},
    code_editor::state::CodeEditorState,
    explorer::{self as explorer_ui, ExplorerState},
    file_dialog::FileDialog,
    finder::QuickFinder,
    import_ui::{NativeFilePicker, PollPicker},
    pins::PinSidebarAction,
    theme::{self, Palette},
};
use anyhow::{Context, Result};
use editor_caches::EditorCaches;
use eframe::egui;
use modals::{ActiveModal, CloseFailedModal, PendingTrustRequest, TrustScriptsModal};
use reqdeck_core::{
    editor::{EditorBuffer, SyntaxKind},
    explorer,
    finder::{RequestIndex, WorkspaceFinder},
    parser,
    response::{ResponseState, ResponseTab},
    script::{self, ScriptLocation, ScriptOutcome, discover},
    state::{FontPreferences, StateStore, UiPreferences},
    workspace::Workspace,
};
use request_session::{InFlightRequest, RequestSession, SendAllBatch};
use response_cache::{BlockKey, RequestIdentity, ResponseKey};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool, mpsc},
};

struct RawJump {
    path: PathBuf,
    char_index: usize,
}

pub struct ReqDeckApp {
    workspace: Workspace,
    state: StateStore,
    prefs: UiPreferences,
    code_editors: HashMap<PathBuf, CodeEditorState>,
    code_editor_lru: Vec<PathBuf>,
    last_recorded_request: Option<(PathBuf, u64, usize)>,
    completion_popup: crate::completion_popup::CompletionPopupState,
    problems: panels::EditorProblems,
    problem_jump: Option<panels::ProblemJump>,
    cards: CardViewState,
    explorer_ui: ExplorerState,
    request_index: RequestIndex,
    scripts_enabled: bool,
    js_api_ref_filter: String,
    http_syntax_ref_filter: String,
    error: Option<String>,
    error_from_flush: bool,
    status: String,
    folder_picker: NativeFilePicker<()>,
    modal: Option<ActiveModal>,
    discard_on_exit: bool,
    focus_editor: bool,
    pending_raw_jump: Option<RawJump>,
    session: RequestSession,
    caches: EditorCaches,
    pending_custom_fonts: bool,
    font_warning: Option<String>,
    styled: bool,
}

fn format_origin_prefix(root: &Path, rel_path: &Path) -> String {
    format!(
        "{} · {}",
        theme::format_workspace_path(root).folder_name,
        reqdeck_core::fs_safe::format_posix_path(rel_path)
    )
}

impl ReqDeckApp {
    pub fn new(initial_workspace: Option<PathBuf>) -> Self {
        #[cfg(test)]
        let storage_path = None;
        #[cfg(not(test))]
        let storage_path = reqdeck_core::state::default_storage_path();
        Self::new_with_state_path(initial_workspace, storage_path)
    }

    pub fn new_with_state_path(
        initial_workspace: Option<PathBuf>,
        storage_path: Option<PathBuf>,
    ) -> Self {
        let mut state = StateStore::with_storage_path(storage_path);
        let load_warning = state.take_load_warning();
        let prefs = state.ui_preferences().clone();
        let mut app = Self {
            workspace: Workspace::default(),
            state,
            prefs,
            code_editors: HashMap::new(),
            code_editor_lru: Vec::new(),
            last_recorded_request: None,
            completion_popup: crate::completion_popup::CompletionPopupState::default(),
            problems: panels::EditorProblems::default(),
            problem_jump: None,
            cards: CardViewState::default(),
            explorer_ui: ExplorerState::default(),
            request_index: RequestIndex::default(),
            scripts_enabled: true,
            js_api_ref_filter: String::new(),
            http_syntax_ref_filter: String::new(),
            error: None,
            error_from_flush: false,
            status: "Open a workspace to get started".into(),
            folder_picker: NativeFilePicker::default(),
            modal: None,
            discard_on_exit: false,
            focus_editor: false,
            pending_raw_jump: None,
            session: RequestSession::default(),
            caches: EditorCaches::default(),
            pending_custom_fonts: false,
            font_warning: None,
            styled: false,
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
    pub(crate) fn finder(&self) -> Option<&QuickFinder> {
        match &self.modal {
            Some(ActiveModal::Finder(finder)) => Some(finder),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn finder_mut(&mut self) -> Option<&mut QuickFinder> {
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
    pub(crate) fn postman_import_dialog(
        &self,
    ) -> Option<&crate::postman_import_dialog::PostmanImportDialog> {
        match &self.modal {
            Some(ActiveModal::PostmanImport(dialog)) => Some(dialog),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn curl_import_dialog(
        &self,
    ) -> Option<&crate::curl_import_dialog::CurlImportDialog> {
        match &self.modal {
            Some(ActiveModal::CurlImport(dialog)) => Some(dialog),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn has_open_path_modal(&self) -> bool {
        matches!(self.modal, Some(ActiveModal::OpenPath(_)))
    }

    /// Returns the paired `.http` path when the open buffer is a `.http.js` sidecar whose
    /// paired `.http` file exists inside the workspace.
    pub(super) fn paired_http_for_open_sidecar(&mut self) -> Option<PathBuf> {
        self.caches.paired_http_for_open_sidecar(&self.workspace)
    }

    pub(super) fn cancel_in_flight(&mut self) {
        if self.session.cancel_in_flight() {
            self.error = None;
            self.status = "Request cancelled".into();
        }
    }

    /// Open a script at a line, keeping the paired request's response visible. Returns whether
    /// it opened.
    pub(super) fn open_script_at(&mut self, location: &ScriptLocation) -> bool {
        let preserved_identity = self.session.response_identity.clone();
        let target_path = PathBuf::from(&location.file);
        if let Err(error) = self.open_file(&target_path) {
            self.error = Some(format!("{error:#}"));
            return false;
        }
        let target_line = location.line.saturating_sub(1);
        let char_index = self
            .workspace
            .buffer()
            .map(|buf| reqdeck_core::editor::line_start_char_index(buf.text(), target_line))
            .unwrap_or(0);
        self.workspace.set_cursor_index(char_index);
        self.pending_raw_jump = Some(RawJump {
            path: target_path,
            char_index,
        });
        self.focus_editor = true;
        self.session.response_identity = preserved_identity;
        true
    }

    pub(super) fn jump_to_script_location(&mut self, location: ScriptLocation) {
        if !self.open_script_at(&location) {
            return;
        }
        // Keep the Scripts report visible while fixing the error.
        self.session.response.set_tab(ResponseTab::Scripts);
        self.status = format!("Jumped to {location}");
    }

    fn report<T>(&mut self, result: Result<T>, success: &str) {
        match result {
            Ok(_) => {
                if !self.error_from_flush {
                    self.error = None;
                }
                self.error_from_flush = false;
                self.status = success.into();
            }
            Err(error) => {
                self.error_from_flush = false;
                self.error = Some(format!("{error:#}"));
            }
        }
    }

    fn flush_state(&mut self) {
        if let Err(error) = self.state.flush()
            && self.error.is_none()
        {
            self.error = Some(format!("Could not save state: {error:#}"));
            self.error_from_flush = true;
        }
    }

    pub fn init_context(&mut self, ctx: &egui::Context) {
        let catalog = crate::fonts::poll_system_catalog(ctx);
        self.apply_fonts(ctx, catalog);
        self.apply_theme(ctx);
        self.styled = true;
    }

    pub(super) fn apply_fonts(
        &mut self,
        ctx: &egui::Context,
        catalog: Option<&crate::fonts::SystemFontCatalog>,
    ) {
        if self.prefs.fonts.mono_family.is_none() {
            let _ = crate::fonts::apply(ctx, &self.prefs.fonts, None);
            self.pending_custom_fonts = false;
            self.record_font_warning(None);
        } else if let Some(catalog) = catalog {
            let report = crate::fonts::apply(ctx, &self.prefs.fonts, Some(catalog));
            self.pending_custom_fonts = false;
            self.record_font_warning(report.warning_message());
        } else {
            let interim = FontPreferences {
                ui_font: self.prefs.fonts.ui_font,
                mono_family: None,
                editor_font_size: self.prefs.fonts.editor_font_size,
            };
            let _ = crate::fonts::apply(ctx, &interim, None);
            self.pending_custom_fonts = true;
        }
    }

    pub(super) fn record_font_warning(&mut self, warning: Option<String>) {
        let prev = self.font_warning.take();
        if let Some(msg) = &warning {
            if self.error.is_none() || self.error.as_deref() == prev.as_deref() {
                self.error = Some(msg.clone());
            }
        } else if prev.is_some() && self.error == prev {
            self.error = None;
        }
        self.font_warning = warning;
    }

    pub(super) fn apply_theme(&self, ctx: &egui::Context) {
        theme::apply(ctx, self.prefs.dark, self.prefs.fonts.editor_font_size);
    }

    pub(super) fn persist_ui_preferences(&mut self) -> bool {
        let changed = self.state.set_ui_preferences(self.prefs.clone());
        self.prefs = self.state.ui_preferences().clone();
        if changed {
            self.flush_state();
        }
        changed
    }

    pub(super) fn mutate_prefs(&mut self, mutate: impl FnOnce(&mut UiPreferences)) -> bool {
        mutate(&mut self.prefs);
        self.persist_ui_preferences()
    }

    fn cached_document(&mut self) -> Option<Arc<parser::Document>> {
        self.caches.cached_document(&self.workspace)
    }

    fn ensure_reconciled_document(&mut self) -> Option<Arc<parser::Document>> {
        self.caches
            .ensure_reconciled_document(&self.workspace, &mut self.state)
    }

    /// Name the request at `index` of the open file, keeping its hooks and responses.
    pub(super) fn set_request_id(&mut self, index: usize, id: &str) {
        let rename = match self.workspace.set_request_id(index, id) {
            Ok(rename) => rename,
            Err(error) => {
                self.error = Some(format!("{error:#}"));
                return;
            }
        };
        let Some(path) = self.workspace.buffer().map(|b| b.path().to_path_buf()) else {
            return;
        };
        let old_key = match rename.old {
            Some(old) if rename.moved => Some(BlockKey::Named(old)),
            Some(_) => None,
            None => Some(BlockKey::Position(self.cards.stable_block_id(&path, index))),
        };
        if let Some(old_key) = old_key {
            self.session
                .rename_block(&path, old_key, BlockKey::Named(id.to_owned()));
        }
        self.error = None;
        self.status = format!("Request named @{id}");
    }

    /// Synchronize pinned requests after structural block edits in the active `.http` buffer.
    /// Returns `true` when any pin metadata changed.
    pub(super) fn apply_block_mutations(&mut self, mutations: &[BlockMutation]) -> bool {
        if mutations.is_empty() {
            return false;
        }
        let Some(path) = self.workspace.buffer().map(|b| b.path().to_path_buf()) else {
            return false;
        };
        let mut pins_changed = false;
        let mut doc: Option<Arc<parser::Document>> = None;
        for mutation in mutations {
            match *mutation {
                BlockMutation::Named { index, ref id } => {
                    let old = BlockKey::Position(self.cards.stable_block_id(&path, index));
                    let new = BlockKey::Named(id.clone());
                    self.session.rename_block(&path, old, new);
                }
                BlockMutation::Inserted { after_index, delta } => match after_index {
                    Some(idx) => self.state.on_blocks_inserted(&path, idx, delta),
                    None => self.state.on_blocks_prepended(&path, delta),
                },
                BlockMutation::Renamed { index } => {
                    let parsed = doc.get_or_insert_with(|| {
                        self.cached_document().unwrap_or_else(|| {
                            Arc::new(parser::parse_document(
                                self.workspace.buffer().map_or("", EditorBuffer::text),
                            ))
                        })
                    });
                    if let Some(block) = parsed.blocks.get(index)
                        && self.state.on_block_renamed(&path, index, block)
                    {
                        pins_changed = true;
                    }
                }
            }
        }
        pins_changed
    }

    fn reconcile_active_buffer(&mut self) {
        if let Some(buffer) = self.workspace.buffer()
            && let Some(editor_state) = self.code_editors.get_mut(buffer.path())
        {
            editor_state.snapshot_text_hash(buffer.text());
        }
        let mut mutations = Vec::new();
        if let Some(buffer) = self.workspace.buffer_mut()
            && buffer.syntax_kind() == SyntaxKind::Http
            && let Some(index) = buffer.edit_text_if_changed(|path, text| {
                let idx = self.cards.commit_active_rename(path, text);
                let changed = idx.is_some();
                (idx, changed)
            })
        {
            mutations.push(BlockMutation::Renamed { index });
        }
        self.apply_block_mutations(&mutations);
        if self.cached_document().is_some() {
            self.caches.reconcile_cached_if_needed(&mut self.state);
        }
    }

    /// Central state transition whenever the active editor file changes (file open, create,
    /// jump, sidecar creation, or import). Ensures completion popups, paired-file metadata,
    /// jump state, card state, and editor render/LRU caches stay consistently synchronized.
    pub(super) fn on_active_file_changed(&mut self, path: &Path, focus_editor: bool) {
        self.completion_popup.close();
        self.caches.invalidate_paired_http_meta();
        self.cards.on_file_opened(path);
        self.pending_raw_jump = None;
        self.problem_jump = None;
        self.focus_editor = focus_editor;
        for (editor_path, state) in &mut self.code_editors {
            if editor_path.as_path() != path {
                state.clear_render_caches();
            }
        }
        self.code_editor_lru.retain(|p| p.as_path() != path);
        self.code_editor_lru.push(path.to_path_buf());
        const MAX_RETAINED_CODE_EDITORS: usize = 32;
        while self.code_editors.len() > MAX_RETAINED_CODE_EDITORS {
            let Some(oldest) = self.code_editor_lru.first().cloned() else {
                break;
            };
            if oldest.as_path() == path {
                break;
            }
            self.code_editor_lru.remove(0);
            self.code_editors.remove(&oldest);
        }
    }

    /// Synchronize session/response state and persisted last-environment after a workspace
    /// mutation that may have switched or cleared the session or active environment.
    pub(super) fn sync_session_after_workspace_change(
        &mut self,
        session_gen_before: u64,
        env_before: Option<&Path>,
    ) -> bool {
        let session_changed = self.workspace.session_generation() != session_gen_before;
        if session_changed {
            self.session.reset_for_session_change(false);
        }
        if self.workspace.selected_environment() != env_before {
            self.sync_last_env();
        }
        session_changed
    }

    /// Unified file-open flow shared by Explorer clicks and the Quick Finder.
    fn open_file(&mut self, path: &Path) -> Result<()> {
        self.reconcile_active_buffer();
        self.workspace.select(path)?;
        self.on_active_file_changed(path, true);
        self.reconcile_active_buffer();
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
                buffer.path().to_path_buf(),
                buffer.syntax_kind() == SyntaxKind::Http,
                self.workspace.cursor_index(),
            )
        };
        if !is_http || !self.state.pins().iter().any(|pin| pin.path == path) {
            return None;
        }
        let block_index = if self.prefs.editor_mode == EditorViewMode::Cards
            && !self.cards.is_raw_fallback(&path)
        {
            self.cards.active_block(&path)?
        } else {
            let doc = self.cached_document()?;
            let buffer = self.workspace.buffer()?;
            let line = parser::cursor_line(buffer.text(), cursor);
            doc.blocks
                .iter()
                .position(|block| block.lines.contains(&line))?
        };
        Some((path, block_index))
    }

    fn save(&mut self) {
        self.reconcile_active_buffer();
        let result = self.workspace.save();
        if result.is_ok() {
            self.caches.invalidate_paired_http_meta();
        }
        self.report(result, "Saved");
        self.flush_state();
    }

    fn build_request_identity(
        cards: &mut CardViewState,
        path: PathBuf,
        index: usize,
        block: &parser::RequestBlock,
    ) -> RequestIdentity {
        let block_key = match &block.request_id {
            Some(id) => BlockKey::Named(id.clone()),
            None => BlockKey::Position(cards.stable_block_id(&path, index)),
        };
        RequestIdentity {
            key: ResponseKey {
                path,
                block: block_key,
            },
            signature: response_cache::block_signature(block),
        }
    }

    /// Resolve the active `.http` block at `block_index` (or under the cursor when `None`)
    /// without mutating session/navigation state.
    fn resolve_request_block(
        &mut self,
        block_index: Option<usize>,
    ) -> Option<(PathBuf, u64, usize, Arc<parser::Document>)> {
        let (path, rev) = {
            let buffer = self
                .workspace
                .buffer()
                .filter(|buffer| buffer.syntax_kind() == SyntaxKind::Http)?;
            (buffer.path().to_path_buf(), buffer.revision())
        };
        let doc = self.cached_document()?;
        let index = match block_index {
            Some(index) => index,
            None => {
                let buffer = self.workspace.buffer()?;
                let line = parser::cursor_line(buffer.text(), self.workspace.cursor_index());
                doc.blocks
                    .iter()
                    .position(|block| block.lines.contains(&line))
                    .or_else(|| (doc.blocks.len() == 1).then_some(0))?
            }
        };
        doc.blocks.get(index)?;
        Some((path, rev, index, doc))
    }

    /// Record the active `.http` request for sidecar re-runs and workspace restore,
    /// skipping redundant allocations when `(path, buffer_rev, index)` is unchanged.
    fn record_active_request(
        &mut self,
        path: &Path,
        buffer_rev: u64,
        index: usize,
        block: &parser::RequestBlock,
    ) {
        if self
            .last_recorded_request
            .as_ref()
            .is_some_and(|(p, r, i)| p.as_path() == path && *r == buffer_rev && *i == index)
        {
            return;
        }
        self.last_recorded_request = Some((path.to_path_buf(), buffer_rev, index));
        self.session
            .last_http_block
            .insert(path.to_path_buf(), (index, block.name.clone()));
        let (method, url) = block.method_and_url();
        self.state
            .set_last_request(Some(reqdeck_core::finder::RequestTarget {
                path: path.to_path_buf(),
                block_index: index,
                line: block.lines.start,
                name: block.name.clone(),
                request_id: block.request_id.clone(),
                method: method.map(str::to_owned),
                url: url.map(str::to_owned),
            }));
    }

    /// Pure identity of the request block at `block_index`, or of the block under the cursor
    /// when `block_index` is `None`. `None` when no `.http` block is selected.
    fn request_identity(&mut self, block_index: Option<usize>) -> Option<RequestIdentity> {
        let (path, _, index, doc) = self.resolve_request_block(block_index)?;
        let block = doc.blocks.get(index)?;
        Some(Self::build_request_identity(
            &mut self.cards,
            path,
            index,
            block,
        ))
    }

    /// Identity of the request block at `block_index` (or under the cursor), also recording it
    /// as the active request for sidecar re-run and session restore.
    fn request_identity_and_record(
        &mut self,
        block_index: Option<usize>,
    ) -> Option<RequestIdentity> {
        let (path, rev, index, doc) = self.resolve_request_block(block_index)?;
        let block = doc.blocks.get(index)?;
        self.record_active_request(&path, rev, index, block);
        Some(Self::build_request_identity(
            &mut self.cards,
            path,
            index,
            block,
        ))
    }

    /// Identity of the request the editor currently points at: the active card in Cards
    /// view, the block under the cursor in Raw view, or (when editing a `.http.js` sidecar)
    /// the currently displayed request if it belongs to the paired `.http` file.
    fn active_request_identity(&mut self) -> Option<RequestIdentity> {
        let (path, is_http) = {
            let buffer = self.workspace.buffer()?;
            (
                buffer.path().to_path_buf(),
                buffer.syntax_kind() == SyntaxKind::Http,
            )
        };
        if !is_http {
            if let Some(http_path) = self.paired_http_for_open_sidecar()
                && self
                    .session
                    .response_identity
                    .as_ref()
                    .is_some_and(|shown| shown.key.path == http_path)
            {
                return self.session.response_identity.clone();
            }
            return None;
        }
        if self.prefs.editor_mode == EditorViewMode::Cards && !self.cards.is_raw_fallback(&path) {
            self.session.raw_panel_override = None;
            let index = self.cards.active_block(&path)?;
            self.request_identity_and_record(Some(index))
        } else {
            let cursor = self.workspace.cursor_index();
            if let Some((override_path, override_cursor, override_index)) =
                self.session.raw_panel_override.clone()
            {
                if override_path == path && override_cursor == cursor {
                    if let Some(identity) = self.request_identity_and_record(Some(override_index)) {
                        return Some(identity);
                    }
                } else {
                    self.session.raw_panel_override = None;
                }
            }
            self.request_identity_and_record(None)
        }
    }

    fn active_editor_snapshot(
        &self,
    ) -> (
        Option<PathBuf>,
        u64,
        usize,
        Option<usize>,
        bool,
        EditorViewMode,
    ) {
        let (path, rev, active_card, raw_fallback) = match self.workspace.buffer() {
            Some(buffer) => {
                let p = buffer.path();
                (
                    Some(p.to_path_buf()),
                    buffer.revision(),
                    self.cards.active_block(p),
                    self.cards.is_raw_fallback(p),
                )
            }
            None => (None, 0, None, false),
        };
        (
            path,
            rev,
            self.workspace.cursor_index(),
            active_card,
            raw_fallback,
            self.prefs.editor_mode,
        )
    }

    /// Keep the response panel in step with the active request: stash the state of the
    /// request being left and restore whatever was cached for the request being entered.
    fn sync_response_panel(&mut self) -> Option<RequestIdentity> {
        let active = self.active_request_identity();
        self.session.sync_panel(active.clone());
        active
    }

    fn open_workspace(&mut self, path: &Path) -> Result<()> {
        self.reconcile_active_buffer();
        self.workspace.open(path)?;
        self.completion_popup.close();
        self.cards.clear();
        self.explorer_ui.reset();
        self.request_index.clear();
        self.caches.clear();
        self.code_editors.clear();
        self.code_editor_lru.clear();
        self.last_recorded_request = None;
        self.problems = panels::EditorProblems::default();
        self.problem_jump = None;
        self.pending_raw_jump = None;
        self.session.reset_for_session_change(true);
        self.modal = None;
        self.focus_editor = false;
        if let Some(root) = self.workspace.root() {
            match self.state.open_workspace(root) {
                Ok(()) => {
                    if let Some(env_path) = self.state.last_env().map(Path::to_path_buf)
                        && self.workspace.environments().contains(&env_path)
                    {
                        let _ = self.workspace.set_environment(Some(env_path));
                    }
                    self.restore_last_request();
                }
                Err(error) => {
                    self.error = Some(format!("Could not save state: {error:#}"));
                }
            }
        }
        Ok(())
    }

    fn restore_last_request(&mut self) {
        let Some(target) = self.state.last_request().cloned() else {
            return;
        };
        if SyntaxKind::for_path(&target.path) != SyntaxKind::Http {
            return;
        }
        if self.workspace.select(&target.path).is_err() {
            return;
        }
        let (open_path, doc, char_index_and_block) = {
            let Some(buffer) = self.workspace.buffer() else {
                return;
            };
            let open_path = buffer.path().to_path_buf();
            let doc = parser::parse_document(buffer.text());
            let resolved =
                reqdeck_core::finder::resolve_request_block(&doc.blocks, &target).map(|idx| {
                    let block = &doc.blocks[idx];
                    let char_index = buffer.text()[..block.bytes.start].chars().count();
                    (idx, char_index)
                });
            (open_path, doc, resolved)
        };
        self.on_active_file_changed(&open_path, false);
        if let Some((block_index, char_index)) = char_index_and_block {
            let block = &doc.blocks[block_index];
            self.activate_block_in_open_buffer(open_path, true, char_index, block_index, block);
        }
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
                match self.open_and_jump_to_block(
                    &pin.path,
                    |state, doc| state.resolve_for_jump(index, doc),
                    || {
                        format!(
                            "Pinned request \"{}\" no longer exists in {}",
                            pin.name,
                            pin.path.display()
                        )
                    },
                ) {
                    Ok(()) => self.flush_state(),
                    Err(error) => self.error = Some(format!("{error:#}")),
                }
            }
        }
    }

    fn open_and_jump_to_block(
        &mut self,
        path: &Path,
        resolve_index: impl FnOnce(&mut StateStore, &parser::Document) -> Option<usize>,
        missing_message: impl FnOnce() -> String,
    ) -> Result<()> {
        self.reconcile_active_buffer();
        self.workspace.select(path)?;
        let (open_path, is_http, doc) = {
            let Some(buffer) = self.workspace.buffer() else {
                anyhow::bail!("Could not open {}", path.display());
            };
            (
                buffer.path().to_path_buf(),
                buffer.syntax_kind() == SyntaxKind::Http,
                parser::parse_document(buffer.text()),
            )
        };
        self.on_active_file_changed(&open_path, false);

        let Some(block_index) = resolve_index(&mut self.state, &doc) else {
            anyhow::bail!("{}", missing_message());
        };

        let block = &doc.blocks[block_index];
        let char_index = self
            .workspace
            .buffer()
            .map_or(0, |b| b.text()[..block.bytes.start].chars().count());
        let block_name =
            self.activate_block_in_open_buffer(open_path, is_http, char_index, block_index, block);
        self.error = None;
        self.status = format!("Jumped to {block_name}");
        Ok(())
    }

    fn activate_block_in_open_buffer(
        &mut self,
        path: PathBuf,
        is_http: bool,
        char_index: usize,
        block_index: usize,
        block: &parser::RequestBlock,
    ) -> String {
        let block_name = block.name.clone();

        self.workspace.set_cursor_index(char_index);
        if is_http && self.prefs.editor_mode == EditorViewMode::Cards {
            self.cards.jump_to_block(&path, block_index, block);
            self.pending_raw_jump = None;
            self.focus_editor = false;
        } else {
            self.pending_raw_jump = Some(RawJump { path, char_index });
            self.focus_editor = true;
        }
        block_name
    }

    /// Open `target.path` (autosaving any dirty buffer) and jump directly to the resolved request
    /// block in either Cards or Raw view.
    pub(super) fn jump_to_request(
        &mut self,
        target: &reqdeck_core::finder::RequestTarget,
    ) -> Result<()> {
        self.open_and_jump_to_block(
            &target.path,
            |_, doc| reqdeck_core::finder::resolve_request_block(&doc.blocks, target),
            || {
                format!(
                    "Request \"{}\" no longer exists in {}",
                    target.name,
                    reqdeck_core::fs_safe::format_posix_path(&target.path)
                )
            },
        )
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
                let Some(root) = self.workspace.root().map(Path::to_path_buf) else {
                    return;
                };
                let files = explorer::file_paths(self.workspace.tree());
                let active_file = self.workspace.buffer().map(|b| b.path().to_path_buf());
                let active_env = self.workspace.selected_environment().map(Path::to_path_buf);
                let active_buffer = self
                    .workspace
                    .buffer()
                    .filter(|b| b.syntax_kind() == SyntaxKind::Http)
                    .map(|b| (b.path(), b.revision(), b.text()));
                let snapshot = self.request_index.sync(&root, &files, active_buffer);
                let inner = WorkspaceFinder::from_snapshot(
                    &files,
                    snapshot,
                    active_file.as_deref(),
                    active_env.as_deref(),
                );
                self.modal = Some(ActiveModal::Finder(Box::new(QuickFinder::new(inner))));
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn explorer_action(&mut self, action: explorer_ui::Action) {
        self.reconcile_active_buffer();
        let deleting = matches!(
            &action,
            explorer_ui::Action::Delete(_) | explorer_ui::Action::DeleteDir(_)
        );
        match action {
            explorer_ui::Action::Open(path) => {
                let result = self.open_file(&path);
                if result.is_err() {
                    self.focus_editor = false;
                }
                self.report(result, "File opened · previous buffer saved");
            }
            explorer_ui::Action::Create(parent) => {
                self.modal = Some(ActiveModal::FileDialog(FileDialog::create(&parent)));
            }
            explorer_ui::Action::CreateDir(parent) => {
                self.modal = Some(ActiveModal::FileDialog(FileDialog::create_dir(&parent)));
            }
            explorer_ui::Action::Rename(path) | explorer_ui::Action::Delete(path) => {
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
            explorer_ui::Action::RenameDir(path) | explorer_ui::Action::DeleteDir(path) => {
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
        let directory = self.workspace.root().map(Path::to_path_buf);
        if let Err(err) = self
            .folder_picker
            .start(ctx, (), "reqdeck-folder-picker", move || {
                let mut dialog = rfd::FileDialog::new().set_title("Open ReqDeck workspace");
                if let Some(directory) = directory {
                    dialog = dialog.set_directory(directory);
                }
                dialog.pick_folder()
            })
        {
            self.error = Some(format!("Could not open folder picker: {err}"));
        }
    }

    fn poll_folder_picker(&mut self) {
        match self.folder_picker.poll() {
            PollPicker::Picked((), Some(path)) => {
                let result = self.open_workspace(&path);
                self.report(result, "Workspace opened");
            }
            PollPicker::Picked((), None) => {
                self.status = "Folder selection canceled or unavailable · use Open path… if no dialog appeared".into();
            }
            PollPicker::Disconnected => {
                self.error = Some("The folder picker stopped unexpectedly".into());
            }
            PollPicker::Idle => {}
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

    pub(super) fn open_curl_import_dialog(&mut self) {
        self.reconcile_active_buffer();
        let active_http_path = self
            .workspace
            .buffer()
            .filter(|b| b.syntax_kind() == SyntaxKind::Http)
            .map(|b| b.path().to_path_buf());
        self.modal = Some(ActiveModal::CurlImport(Box::new(
            crate::curl_import_dialog::CurlImportDialog::new(active_http_path),
        )));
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

    fn poll_http_worker(&mut self, ctx: &egui::Context) {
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

        let transport_error = outcome.response.is_err();
        let failed_tests = outcome
            .report
            .as_ref()
            .map_or(0, reqdeck_core::script::HookReport::failed_test_count);
        let aborted_by_script = outcome
            .report
            .as_ref()
            .is_some_and(|report| report.aborted.is_some());
        let has_hook_error = outcome
            .report
            .as_ref()
            .is_some_and(reqdeck_core::script::HookReport::has_hook_error);
        let has_script_failure = outcome
            .report
            .as_ref()
            .is_some_and(reqdeck_core::script::HookReport::has_failures);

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
            if transport_error || has_script_failure {
                let Some(batch) = self.session.send_all.take() else {
                    return;
                };
                let step = batch.next_index + 1;
                let total = batch.total;
                self.status = if transport_error {
                    if aborted_by_script {
                        format!("Send All stopped at {step}/{total} · request aborted by script")
                    } else if has_hook_error {
                        format!("Send All stopped at {step}/{total} · script error")
                    } else {
                        format!("Send All stopped at {step}/{total} · request failed")
                    }
                } else if failed_tests > 0 {
                    let noun = if failed_tests == 1 {
                        "assertion"
                    } else {
                        "assertions"
                    };
                    format!("Send All stopped at {step}/{total} · {failed_tests} {noun} failed")
                } else {
                    format!("Send All stopped at {step}/{total} · script error")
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
                self.modal = Some(ActiveModal::CloseFailed(CloseFailedModal));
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
            self.mutate_prefs(|prefs| prefs.sidebar_open = !prefs.sidebar_open);
        }
        send_requested
    }

    fn show(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !self.styled {
            self.init_context(&ctx);
        }
        if self.pending_custom_fonts
            && let Some(catalog) = crate::fonts::poll_system_catalog(&ctx)
        {
            self.apply_fonts(&ctx, Some(catalog));
        }
        let p = Palette::of(&ctx);
        self.poll_folder_picker();
        self.poll_http_worker(&ctx);

        let send_requested = self.handle_shortcuts_and_close(&ctx);
        let modal_open = self.modal.is_some();
        let buffer_dirty = self.workspace.has_unsaved_changes();

        self.show_toolbar(ui, &ctx, modal_open, &p);
        self.show_status_bar(ui, buffer_dirty, &p);
        self.show_sidebar(ui, &ctx, modal_open, buffer_dirty, &p);
        let active_before = self.sync_response_panel();
        self.show_response_panel(ui, modal_open, &p);
        let snapshot_before = self.active_editor_snapshot();
        let card_send_index = self.show_editor_panel(ui, &ctx, modal_open, &p);
        let snapshot_after = self.active_editor_snapshot();
        if snapshot_after != snapshot_before {
            let active_after = self.active_request_identity();
            if snapshot_after.2 != snapshot_before.2 || active_after != active_before {
                self.session.sync_panel(active_after);
                ctx.request_repaint();
            }
        }

        // Consume Ctrl+Enter before the editors, but send after rendering so the cursor
        // and buffer are current. A toolbar click uses the editor's remembered cursor
        // or the active request card in Cards view.
        if let Some(index) = card_send_index {
            self.start_request(&ctx, Some(index));
        } else if send_requested {
            let block_index = self.workspace.buffer().and_then(|buffer| {
                if buffer.syntax_kind() != SyntaxKind::Http {
                    return None;
                }
                if self.prefs.editor_mode == EditorViewMode::Cards
                    && !self.cards.is_raw_fallback(buffer.path())
                {
                    self.cards.active_block(buffer.path())
                } else {
                    let doc = self.caches.cached_document(&self.workspace)?;
                    (doc.blocks.len() == 1).then_some(0)
                }
            });
            self.start_request(&ctx, block_index);
        }

        self.show_active_modal(&ctx);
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

impl eframe::App for ReqDeckApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self) {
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
    use crate::test_util::key_input;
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

    #[test]
    fn save_failure_prevents_spawning_http_worker() {
        let (dir, mut workspace) = workspace();
        workspace
            .buffer_mut()
            .unwrap()
            .edit_text(|t| *t = "GET http://127.0.0.1:1/never".into());
        fs::write(dir.path().join("a.http"), "external edit").unwrap();
        let mut app = ReqDeckApp::new(None);
        app.workspace = workspace;
        app.start_request(&egui::Context::default(), None);
        assert!(app.session.http_worker.is_none());
        assert!(!app.session.response.pending);
        assert!(app.error.as_ref().unwrap().contains("changed outside"));
        assert!(app.workspace.buffer().unwrap().is_dirty());
    }

    #[test]
    fn finder_opens_selected_file_and_autosaves_previous_buffer() {
        let (dir, workspace) = workspace();
        let mut app = ReqDeckApp::new(None);
        app.workspace = workspace;
        app.workspace
            .buffer_mut()
            .unwrap()
            .edit_text(|t| *t = "POST /saved-by-finder\n".into());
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
        assert_eq!(app.workspace.buffer().unwrap().path(), Path::new("b.http"));
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            "POST /saved-by-finder\n"
        );
    }

    #[test]
    fn cancelling_finder_preserves_unsaved_buffer_and_does_not_write() {
        let (dir, workspace) = workspace();
        let mut app = ReqDeckApp::new(None);
        app.workspace = workspace;
        app.workspace
            .buffer_mut()
            .unwrap()
            .edit_text(|t| *t = "POST /unsaved\n".into());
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
        assert_eq!(app.workspace.buffer().unwrap().text(), "POST /unsaved\n");
        assert!(app.workspace.buffer().unwrap().is_dirty());
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            "GET /a\n"
        );
    }

    #[test]
    fn finder_save_failure_keeps_dialog_and_buffer_intact() {
        let (dir, workspace) = workspace();
        let mut app = ReqDeckApp::new(None);
        app.workspace = workspace;
        app.workspace
            .buffer_mut()
            .unwrap()
            .edit_text(|t| *t = "POST /mine\n".into());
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
        assert_eq!(app.workspace.buffer().unwrap().path(), Path::new("a.http"));
        assert_eq!(app.workspace.buffer().unwrap().text(), "POST /mine\n");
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
        let mut app = ReqDeckApp::new(None);
        app.workspace = workspace;
        app.toggle_finder();
        app.finder_mut().unwrap().set_query("ignored".into());
        assert!(app.finder().unwrap().selected_item().is_none());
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
            assert_eq!(app.workspace.buffer().unwrap().path(), Path::new("a.http"));
        }
    }

    #[test]
    fn confirmation_cancellation_saves_but_does_not_delete() {
        let (dir, workspace) = workspace();
        let mut app = ReqDeckApp::new(None);
        app.workspace = workspace;
        app.workspace
            .buffer_mut()
            .unwrap()
            .edit_text(|t| *t = "POST /saved-before-confirm\n".into());
        app.explorer_action(explorer_ui::Action::Delete(PathBuf::from("a.http")));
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
        assert_eq!(app.workspace.buffer().unwrap().path(), Path::new("a.http"));
    }

    #[test]
    fn clean_external_changes_block_rename_and_delete_dialogs() {
        let (dir, workspace) = workspace();
        let mut app = ReqDeckApp::new(None);
        app.workspace = workspace;
        fs::write(dir.path().join("a.http"), "external").unwrap();
        for action in [
            explorer_ui::Action::Rename(PathBuf::from("a.http")),
            explorer_ui::Action::Delete(PathBuf::from("a.http")),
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
        let mut app = ReqDeckApp::new(None);
        app.workspace = workspace;
        app.workspace
            .buffer_mut()
            .unwrap()
            .edit_text(|t| *t = "POST /mine".into());
        fs::write(dir.path().join("a.http"), "external").unwrap();
        app.explorer_action(explorer_ui::Action::Delete(PathBuf::from("b.http")));
        assert!(app.file_dialog().is_none());
        assert!(dir.path().join("b.http").exists());
        assert!(app.workspace.buffer().unwrap().is_dirty());
    }

    #[test]
    fn workspace_switch_closes_navigation_and_stale_ticket_cannot_touch_new_workspace() {
        let (dir, workspace) = workspace();
        let mut app = ReqDeckApp::new(None);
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
        let mut app = ReqDeckApp::new(None);
        app.workspace = workspace;
        let ticket = app
            .workspace
            .prepare_file_action(Path::new("a.http"))
            .unwrap();

        let (_tx, rx) = mpsc::channel();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        app.session.http_worker = Some(InFlightRequest {
            receiver: rx,
            cancel: Arc::clone(&cancel_flag),
            workspace_root: app.workspace.root().unwrap().to_path_buf(),
            session_generation: app.workspace.session_generation(),
            file_path: PathBuf::from("a.http"),
            request_id: Some("login".into()),
            origin_prefix: "origin".into(),
            request_name: "req".into(),
            environment_label: "None".into(),
            origin: "origin".into(),
            identity: None,
            generation: 0,
        });
        app.session.sending_block = Some((PathBuf::from("a.http"), 0));
        app.pending_raw_jump = Some(RawJump {
            path: PathBuf::from("a.http"),
            char_index: 5,
        });

        app.sync_file_operation_state(&FileOperation::Rename(ticket.clone()), Path::new("c.http"));
        assert_eq!(
            app.session.http_worker.as_ref().unwrap().file_path,
            Path::new("c.http")
        );
        assert_eq!(
            app.session.sending_block.as_ref().unwrap().0,
            Path::new("c.http")
        );
        assert_eq!(
            app.pending_raw_jump.as_ref().unwrap().path,
            Path::new("c.http")
        );

        let mut deleted_ticket = ticket;
        deleted_ticket.path = PathBuf::from("c.http");
        app.sync_file_operation_state(&FileOperation::Delete(deleted_ticket), Path::new("c.http"));
        assert!(cancel_flag.load(std::sync::atomic::Ordering::Relaxed));
        assert!(app.session.http_worker.is_none());
        assert!(app.session.sending_block.is_none());
        assert!(app.pending_raw_jump.is_none());
    }

    #[test]
    fn ctrl_p_opens_finder_in_full_ui_including_egui_layout_passes() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.http"), "GET /a\n").unwrap();
        fs::write(dir.path().join("b.http"), "GET /b\n").unwrap();
        let mut app = ReqDeckApp::new(Some(dir.path().to_path_buf()));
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
            app.finder()
                .unwrap()
                .selected_item()
                .map(reqdeck_core::finder::FinderItem::path),
            Some(Path::new("b.http"))
        );
        ctx.run_ui(key_input(egui::Key::Enter), |ui| app.show(ui))
            .textures_delta
            .clear();
        assert!(app.finder().is_none());
        assert_eq!(app.workspace.buffer().unwrap().path(), Path::new("b.http"));
        assert_eq!(app.workspace.buffer().unwrap().text(), "GET /b\n");
        assert!(!app.workspace.buffer().unwrap().is_dirty());
    }
}

#[cfg(test)]
mod ui_tests;
