use crate::{
    cards::{CardAction, CardShowContext, CardViewState, EditorViewMode},
    editor::{self, HighlightCache},
    explorer::{ExplorerContext, ExplorerState, ExplorerUiAction},
    file_dialog::{DialogAction, FileDialog, FileOperation},
    finder::{FileFinder, FinderAction},
    import_dialog::{ImportAction, ImportDialog},
    pins::{self, PinSidebarAction},
    response::{ResponseView, SplitDirection},
    toolbar::{self, ToolbarAction, ToolbarContext},
};
use anyhow::{Context, Result};
use eframe::egui;
use posterman_core::{
    editor::{EditorBuffer, SyntaxKind},
    explorer,
    http::{self, HttpResponse},
    parser,
    state::StateStore,
    workspace::Workspace,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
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

struct RawJump {
    path: PathBuf,
    char_index: usize,
    line: usize,
}

struct InFlightRequest {
    receiver: mpsc::Receiver<Result<HttpResponse>>,
    workspace_root: PathBuf,
    selected_environment: Option<PathBuf>,
    file_path: PathBuf,
    request_id: Option<String>,
}

pub struct PostermanApp {
    workspace: Workspace,
    state: StateStore,
    highlight: HighlightCache,
    cards: CardViewState,
    explorer_ui: ExplorerState,
    sidebar_open: bool,
    error: Option<String>,
    status: String,
    folder_picker: Option<mpsc::Receiver<Option<PathBuf>>>,
    open_path: Option<String>,
    close_failed: bool,
    discard_on_exit: bool,
    focus_editor: bool,
    pending_raw_jump: Option<RawJump>,
    http_worker: Option<InFlightRequest>,
    sending_block: Option<(PathBuf, usize)>,
    response: ResponseView,
    show_cached: bool,
    finder: Option<FileFinder>,
    file_dialog: Option<FileDialog>,
    import_dialog: Option<ImportDialog>,
    dark: bool,
    styled: bool,
    split: SplitDirection,
    doc_cache: Option<CachedDocument>,
    known_vars_cache: Option<CachedKnownVars>,
    known_vars_seq: u64,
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
        let mut app = Self {
            workspace: Workspace::default(),
            state,
            highlight: HighlightCache::default(),
            cards: CardViewState::default(),
            explorer_ui: ExplorerState::default(),
            sidebar_open: true,
            error: None,
            status: "Open a workspace to get started".into(),
            folder_picker: None,
            open_path: None,
            close_failed: false,
            discard_on_exit: false,
            focus_editor: false,
            pending_raw_jump: None,
            http_worker: None,
            sending_block: None,
            response: ResponseView::default(),
            show_cached: false,
            finder: None,
            file_dialog: None,
            import_dialog: None,
            dark: true,
            styled: false,
            split: SplitDirection::default(),
            doc_cache: None,
            known_vars_cache: None,
            known_vars_seq: 0,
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

    fn open_workspace(&mut self, path: &Path) -> Result<()> {
        self.reconcile_active_buffer();
        self.workspace.open(path)?;
        self.cards.clear();
        self.explorer_ui.reset();
        self.doc_cache = None;
        self.known_vars_cache = None;
        self.pending_raw_jump = None;
        self.show_cached = false;
        self.finder = None;
        self.file_dialog = None;
        self.import_dialog = None;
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
                if is_http && self.cards.mode == EditorViewMode::Cards {
                    self.cards.on_file_opened(&path);
                    self.cards.jump_to_block(&path, block_index, block);
                    self.pending_raw_jump = None;
                    self.focus_editor = false;
                } else {
                    self.cards.on_file_opened(&path);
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
        if self.finder.is_some() {
            self.finder = None;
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
                self.finder = Some(FileFinder::new(explorer::file_paths(self.workspace.tree())))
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
                self.reconcile_active_buffer();
                let result = self.workspace.select(&path);
                if result.is_ok() {
                    self.cards.on_file_opened(&path);
                    self.pending_raw_jump = None;
                    self.reconcile_active_buffer();
                    self.focus_editor = true;
                } else {
                    self.focus_editor = false;
                }
                self.report(result, "File opened · previous buffer saved");
                self.flush_state();
            }
            explorer::Action::Create(parent) => {
                self.file_dialog = Some(FileDialog::create(&parent))
            }
            explorer::Action::CreateDir(parent) => {
                self.file_dialog = Some(FileDialog::create_dir(&parent))
            }
            explorer::Action::Rename(path) | explorer::Action::Delete(path) => {
                match self.workspace.prepare_file_action(&path) {
                    Ok(ticket) => {
                        self.file_dialog = Some(if deleting {
                            FileDialog::delete(ticket)
                        } else {
                            FileDialog::rename(ticket)
                        })
                    }
                    Err(error) => self.error = Some(format!("{error:#}")),
                }
            }
            explorer::Action::RenameDir(path) | explorer::Action::DeleteDir(path) => {
                match self.workspace.prepare_dir_action(&path) {
                    Ok(ticket) => {
                        self.file_dialog = Some(if deleting {
                            FileDialog::delete_dir(ticket)
                        } else {
                            FileDialog::rename_dir(ticket)
                        })
                    }
                    Err(error) => self.error = Some(format!("{error:#}")),
                }
            }
        }
    }

    fn show_navigation_dialogs(&mut self, ctx: &egui::Context) {
        if let Some(mut finder) = self.finder.take() {
            match finder.show(ctx) {
                Some(FinderAction::Open(path)) => {
                    self.reconcile_active_buffer();
                    match self.workspace.select(&path) {
                        Ok(()) => {
                            self.cards.on_file_opened(&path);
                            self.pending_raw_jump = None;
                            self.reconcile_active_buffer();
                            self.focus_editor = true;
                            self.report(Ok(()), "File opened · previous buffer saved");
                            self.flush_state();
                        }
                        Err(error) => {
                            finder.error = Some(format!("{error:#}"));
                            self.finder = Some(finder);
                        }
                    }
                }
                Some(FinderAction::Cancel) => self.focus_editor = true,
                None => self.finder = Some(finder),
            }
        }
        if let Some(mut dialog) = self.file_dialog.take() {
            match dialog.show(ctx) {
                Some(DialogAction::Apply(path)) => {
                    let old_id = self
                        .workspace
                        .buffer()
                        .map(|buffer| egui::Id::new((self.workspace.root(), &buffer.path)));
                    let renaming_active = match &dialog.operation {
                        FileOperation::Rename(ticket) => self
                            .workspace
                            .buffer()
                            .is_some_and(|buffer| buffer.path == ticket.path),
                        FileOperation::RenameDir(ticket) => self
                            .workspace
                            .buffer()
                            .is_some_and(|buffer| buffer.path.starts_with(&ticket.path)),
                        _ => false,
                    };
                    let (result, message) = match &dialog.operation {
                        FileOperation::Create => {
                            (self.workspace.create_file(&path), "File created")
                        }
                        FileOperation::CreateDir => {
                            (self.workspace.create_dir(&path), "Folder created")
                        }
                        FileOperation::Rename(ticket) => {
                            (self.workspace.rename_file(ticket, &path), "File renamed")
                        }
                        FileOperation::RenameDir(ticket) => {
                            (self.workspace.rename_dir(ticket, &path), "Folder renamed")
                        }
                        FileOperation::Delete(ticket) => {
                            (self.workspace.delete_file(ticket), "File deleted")
                        }
                        FileOperation::DeleteDir(ticket) => {
                            (self.workspace.delete_dir(ticket), "Folder deleted")
                        }
                    };
                    match result {
                        Ok(warning) => {
                            match &dialog.operation {
                                FileOperation::Create => self.cards.on_file_opened(&path),
                                FileOperation::CreateDir => {}
                                FileOperation::Rename(ticket) => {
                                    self.cards.on_file_renamed(&ticket.path, &path);
                                    self.state.on_file_renamed(&ticket.path, &path);
                                    if let Some((sending_path, _)) = &mut self.sending_block
                                        && *sending_path == ticket.path
                                    {
                                        *sending_path = path.clone();
                                    }
                                }
                                FileOperation::RenameDir(ticket) => {
                                    self.cards.on_dir_renamed(&ticket.path, &path);
                                    self.state.on_dir_renamed(&ticket.path, &path);
                                    self.explorer_ui.on_dir_renamed(&ticket.path, &path);
                                    if let Some((sending_path, _)) = &mut self.sending_block
                                        && let Ok(rest) = sending_path.strip_prefix(&ticket.path)
                                    {
                                        *sending_path = path.join(rest);
                                    }
                                }
                                FileOperation::Delete(ticket) => {
                                    self.cards.on_file_deleted(&ticket.path);
                                    self.state.on_file_deleted(&ticket.path);
                                }
                                FileOperation::DeleteDir(ticket) => {
                                    self.cards.on_dir_deleted(&ticket.path);
                                    self.state.on_dir_deleted(&ticket.path);
                                    self.explorer_ui.on_dir_deleted(&ticket.path);
                                }
                            }
                            self.flush_state();
                            if renaming_active
                                && let Some(old_id) = old_id
                                && let Some(state) =
                                    egui::text_edit::TextEditState::load(ctx, old_id)
                                && let Some(buffer) = self.workspace.buffer()
                            {
                                state.store(
                                    ctx,
                                    egui::Id::new((self.workspace.root(), &buffer.path)),
                                );
                            }
                            self.status = message.into();
                            self.error = warning;
                            self.focus_editor = true;
                        }
                        Err(error) => {
                            dialog.error = Some(format!("{error:#}"));
                            self.file_dialog = Some(dialog);
                        }
                    }
                }
                Some(DialogAction::Cancel) => self.focus_editor = true,
                None => self.file_dialog = Some(dialog),
            }
        }
        if let Some(mut dialog) = self.import_dialog.take() {
            match dialog.show(ctx, &self.workspace) {
                Some(ImportAction::Import(plan)) => {
                    let target_folder = dialog.target_folder.trim().to_owned();
                    match self.workspace.import_openapi(&plan) {
                        Ok(summary) => {
                            let ep_noun = if summary.endpoint_count == 1 {
                                "endpoint"
                            } else {
                                "endpoints"
                            };
                            let file_noun = if summary.http_file_count == 1 {
                                "file"
                            } else {
                                "files"
                            };
                            let folder_display = if target_folder.ends_with('/') {
                                target_folder
                            } else {
                                format!("{target_folder}/")
                            };
                            self.status = match &summary.env_file {
                                Some(env_path) => format!(
                                    "Imported {} {ep_noun} into {folder_display} ({} {file_noun} + {})",
                                    summary.endpoint_count,
                                    summary.http_file_count,
                                    env_path.display()
                                ),
                                None => format!(
                                    "Imported {} {ep_noun} into {folder_display} ({} {file_noun})",
                                    summary.endpoint_count, summary.http_file_count
                                ),
                            };
                            if let Some(first) = &summary.first_http_file {
                                self.cards.on_file_opened(first);
                            }
                            self.error = summary.warning;
                            self.focus_editor = true;
                        }
                        Err(error) => {
                            dialog.recompute_plan(&self.workspace);
                            dialog.error = Some(format!("{error:#}"));
                            self.import_dialog = Some(dialog);
                        }
                    }
                }
                Some(ImportAction::Cancel) => self.focus_editor = true,
                None => self.import_dialog = Some(dialog),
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

    fn start_request(&mut self, ctx: &egui::Context, block_index: Option<usize>) {
        if self.http_worker.is_some() {
            return;
        }
        self.reconcile_active_buffer();
        let origin = match (self.workspace.root(), self.workspace.buffer()) {
            (Some(root), Some(buffer)) => format!("{} · {}", root.display(), buffer.path.display()),
            _ => "No selected request".into(),
        };
        let buffer_path = self.workspace.buffer().map(|buffer| buffer.path.clone());
        self.response.begin(origin.clone());
        let prepared = match block_index {
            Some(index) => self.workspace.prepare_request_by_index(index),
            None => self.workspace.prepare_request(),
        };
        match prepared.and_then(|prepared| {
            self.response.origin = format!(
                "{origin} · {} · {} · env: {}",
                prepared.name,
                prepared.request.method,
                self.workspace.environment_label()
            );
            let repaint_ctx = ctx.clone();
            let receiver =
                http::spawn_resolved(prepared.request, move || repaint_ctx.request_repaint())?;
            Ok(InFlightRequest {
                receiver,
                workspace_root: prepared.workspace_root,
                selected_environment: prepared.selected_environment,
                file_path: prepared.file_path,
                request_id: prepared.request_id,
            })
        }) {
            Ok(in_flight) => {
                self.http_worker = Some(in_flight);
                self.sending_block = block_index.zip(buffer_path).map(|(idx, path)| (path, idx));
                self.error = None;
                self.status = "Sending request…".into();
            }
            Err(error) => {
                self.error = Some(format!("{error:#}"));
                self.response.finish(Err(error));
                self.status = "Request not sent".into();
            }
        }
        ctx.request_repaint();
    }

    fn poll_http_worker(&mut self) {
        let Some(in_flight) = &self.http_worker else {
            return;
        };
        let result = match in_flight.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("HTTP worker stopped unexpectedly"))
            }
        };
        let in_flight = self.http_worker.take().unwrap();
        let mut cached_as = None;
        if let Ok(response) = &result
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
        self.status = match (&result, &cached_as) {
            (Ok(_), Some(id)) => format!("Response received · cached as @{id}"),
            (Ok(_), None) => "Response received".into(),
            (Err(_), _) => "Request failed · see response pane".into(),
        };
        self.response.finish(result);
        self.response.cached_as = cached_as;
        self.sending_block = None;
    }
}

impl PostermanApp {
    fn show(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !self.styled {
            crate::icons::install(&ctx);
            crate::theme::apply(&ctx, self.dark);
            self.styled = true;
        }
        let p = crate::theme::Palette::of(&ctx);
        self.poll_folder_picker();
        self.poll_http_worker();
        let other_modal = self.file_dialog.is_some()
            || self.import_dialog.is_some()
            || self.open_path.is_some()
            || self.close_failed;
        if !other_modal
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::P))
        {
            self.toggle_finder();
        }
        let modal_open = self.finder.is_some() || other_modal;
        let mut send_requested = !modal_open
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::Enter));
        if ctx.input(|input| input.viewport().close_requested()) && !self.discard_on_exit {
            self.reconcile_active_buffer();
            if let Err(error) = self.workspace.save() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.error = Some(format!("{error:#}"));
                self.close_failed = true;
                self.finder = None;
                self.file_dialog = None;
                self.import_dialog = None;
            }
        }

        if !modal_open
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::S))
        {
            self.save();
        }
        if !modal_open
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::O))
        {
            self.pick_folder(&ctx);
        }
        if !modal_open
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::B))
        {
            self.sidebar_open = !self.sidebar_open;
        }

        let cached_count = self.workspace.cached_responses().len();
        if cached_count == 0 {
            self.show_cached = false;
        }
        let can_send = self.http_worker.is_none()
            && self.workspace.buffer().is_some_and(|buffer| {
                buffer
                    .path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("http"))
            });
        let send_tooltip = if self.cards.mode == EditorViewMode::Cards
            && self.workspace.buffer().is_some_and(|buffer| {
                buffer.syntax_kind() == SyntaxKind::Http
                    && !self.cards.is_raw_fallback(&buffer.path)
            }) {
            "Send active request · Ctrl+Enter · saves first"
        } else {
            "Send request under cursor · Ctrl+Enter · saves first"
        };
        let buffer_dirty = self
            .workspace
            .buffer()
            .is_some_and(EditorBuffer::is_dirty_cached);
        let env_label = self.workspace.environment_label();
        let mut toolbar_action = None;
        egui::Panel::top("toolbar")
            .frame(crate::theme::toolbar_frame(&p))
            .show(ui, |ui| {
                if modal_open {
                    ui.disable();
                }
                let toolbar_ctx = ToolbarContext {
                    workspace_root: self.workspace.root(),
                    environments: self.workspace.environments(),
                    selected_environment: self.workspace.selected_environment(),
                    environment_label: &env_label,
                    has_buffer: self.workspace.buffer().is_some(),
                    buffer_dirty,
                    folder_picker_busy: self.folder_picker.is_some(),
                    can_send,
                    send_tooltip,
                    cached_count,
                    show_cached: self.show_cached,
                    sidebar_open: self.sidebar_open,
                    dark: self.dark,
                    split: self.split,
                };
                toolbar_action = toolbar::show(ui, &toolbar_ctx);
            });
        if let Some(action) = toolbar_action {
            match action {
                ToolbarAction::OpenFolder => self.pick_folder(&ctx),
                ToolbarAction::OpenPath => {
                    self.open_path = Some(
                        self.workspace
                            .root()
                            .map(|path| path.display().to_string())
                            .unwrap_or_default(),
                    );
                }
                ToolbarAction::Save => self.save(),
                ToolbarAction::ToggleFinder => self.toggle_finder(),
                ToolbarAction::Import => self.import_dialog = Some(ImportDialog::new()),
                ToolbarAction::ToggleSidebar => self.sidebar_open = !self.sidebar_open,
                ToolbarAction::ToggleTheme => {
                    self.dark = !self.dark;
                    crate::theme::apply(&ctx, self.dark);
                }
                ToolbarAction::SetSplit(split) => {
                    self.split = split;
                    ctx.request_repaint();
                }
                ToolbarAction::SelectEnvironment(selected_environment) => {
                    let had_cache = !self.workspace.cached_responses().is_empty();
                    let result = self.workspace.set_environment(selected_environment);
                    if result.is_ok() {
                        self.show_cached = false;
                    }
                    self.report(
                        result,
                        if had_cache {
                            "Environment selected · buffer saved · cached responses cleared"
                        } else {
                            "Environment selected · buffer saved"
                        },
                    );
                }
                ToolbarAction::ToggleCached => self.show_cached = !self.show_cached,
                ToolbarAction::Send => send_requested = true,
                ToolbarAction::CopyWorkspacePath(root) => {
                    ctx.copy_text(root.display().to_string());
                    self.error = None;
                    self.status = "Workspace path copied".into();
                }
            }
        }

        egui::Panel::bottom("status")
            .frame(crate::theme::status_frame(&p))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if let Some(error) = &self.error {
                        crate::theme::status_dot(ui, p.danger);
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
                        crate::theme::status_dot(
                            ui,
                            if self.http_worker.is_some() {
                                p.accent
                            } else {
                                p.success
                            },
                        );
                        ui.label(&self.status);
                        if buffer_dirty {
                            crate::theme::pill(
                                ui,
                                "Modified · saves on switch or close",
                                p.warning,
                                p.tint(p.warning, if p.dark { 40 } else { 28 }),
                            );
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.http_worker.is_some() {
                            crate::theme::pill(ui, "Sending", p.accent, p.tint(p.accent, 40));
                        }
                    });
                });
            });

        let active_pin = self.active_pinned_target();
        let mut pin_action = None;
        let mut explorer_ui_action = None;
        if self.sidebar_open {
            egui::Panel::left("explorer")
                .default_size(248.0)
                .min_size(170.0)
                .max_size(480.0)
                .frame(crate::theme::panel_frame(&p))
                .show(ui, |ui| {
                    if modal_open {
                        ui.disable();
                    }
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
                        selected: self.workspace.buffer().map(|buffer| buffer.path.as_path()),
                        selected_dirty: buffer_dirty,
                        selected_env: self.workspace.selected_environment(),
                    };
                    if let Some(action) =
                        crate::explorer::show_panel(ui, &mut self.explorer_ui, &explorer_ctx)
                    {
                        explorer_ui_action = Some(action);
                    }
                });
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
                ExplorerUiAction::OpenWorkspace => self.pick_folder(&ctx),
            }
        }

        match self.split {
            SplitDirection::Horizontal => {
                let max_height = (ui.available_height() - 120.0).max(100.0);
                egui::Panel::bottom("response")
                    .resizable(true)
                    .default_size(260.0)
                    .min_size(100.0)
                    .max_size(max_height)
                    .frame(crate::theme::panel_frame(&p))
                    .show(ui, |ui| {
                        if modal_open {
                            ui.disable();
                        }
                        ui.set_min_height(ui.available_height());
                        self.response.show(ui, &mut self.split);
                    });
            }
            SplitDirection::Vertical => {
                let max_width = (ui.available_width() - 180.0).max(220.0);
                egui::Panel::right("response_right")
                    .resizable(true)
                    .default_size(460.0)
                    .min_size(220.0)
                    .max_size(max_width)
                    .frame(crate::theme::panel_frame(&p))
                    .show(ui, |ui| {
                        if modal_open {
                            ui.disable();
                        }
                        ui.set_min_size(ui.available_size());
                        self.response.show(ui, &mut self.split);
                    });
            }
        }

        let root = self.workspace.root().map(Path::to_path_buf);
        let selected_env = self.workspace.selected_environment().map(Path::to_path_buf);
        let (known_vars, known_rev) = self.cached_known_variables();
        let cached_keys = self.workspace.cached_responses().keys_arc();
        let responses_rev = self.workspace.cached_responses().revision();
        let env_names_error = self.workspace.env_names_error().map(str::to_owned);
        let mut cursor_index = self.workspace.cursor_index();
        let any_sending = self.http_worker.is_some();
        let sending_block_ref = self.sending_block.clone();
        let mut card_send_index: Option<usize> = None;
        let mut pin_toggled: Option<bool> = None;
        let mut pin_renamed = false;
        let cached_doc = if self.cards.mode == EditorViewMode::Cards {
            self.ensure_reconciled_document()
        } else {
            None
        };
        let buffer_dirty = self
            .workspace
            .buffer()
            .is_some_and(EditorBuffer::is_dirty_cached);
        egui::CentralPanel::default()
            .frame(crate::theme::editor_frame(&p))
            .show(ui, |ui| {
                if modal_open {
                    ui.disable();
                }
                if let Some(buffer) = self.workspace.buffer_mut() {
                    let is_http = buffer.syntax_kind() == SyntaxKind::Http;
                    let is_active_env = selected_env.as_deref() == Some(buffer.path.as_path());
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if is_http {
                                let prev_mode = self.cards.mode;
                                let (cards_resp, raw_resp) = crate::theme::segmented_toggle(
                                    ui,
                                    (
                                        crate::icons::LAYOUT_LIST,
                                        "Cards",
                                        self.cards.mode == EditorViewMode::Cards,
                                    ),
                                    (
                                        crate::icons::CODE,
                                        "Raw",
                                        self.cards.mode == EditorViewMode::Raw,
                                    ),
                                    &p,
                                );
                                let cards_clicked = cards_resp
                                    .on_hover_text("Show collapsible per-request cards")
                                    .clicked();
                                let raw_clicked = raw_resp
                                    .on_hover_text("Edit full .http file as plain text")
                                    .clicked();
                                if cards_clicked {
                                    self.cards.mode = EditorViewMode::Cards;
                                    self.cards.exit_raw_fallback(&buffer.path);
                                } else if raw_clicked {
                                    self.cards.mode = EditorViewMode::Raw;
                                }
                                if (raw_clicked || cards_clicked) && self.cards.mode != prev_mode {
                                    if self.cards.mode == EditorViewMode::Raw
                                        && let Some(index) = self
                                            .cards
                                            .commit_active_rename(&buffer.path, &mut buffer.text)
                                    {
                                        buffer.mark_modified();
                                        let updated_doc = parser::parse_document(&buffer.text);
                                        if let Some(block) = updated_doc.blocks.get(index)
                                            && self.state.on_block_renamed(
                                                &buffer.path,
                                                index,
                                                block,
                                            )
                                        {
                                            pin_renamed = true;
                                        }
                                    }
                                    ui.ctx().request_repaint();
                                }
                                ui.add_space(4.0);
                                let summary = cached_doc.as_deref().and_then(|doc| {
                                    self.cards.header_summary(&buffer.path, doc)
                                });
                                if let Some(summary) = summary {
                                    ui.label(egui::RichText::new(summary).small().color(p.weak));
                                } else {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "line {}",
                                            parser::cursor_line(&buffer.text, cursor_index) + 1
                                        ))
                                        .small()
                                        .color(p.weak),
                                    );
                                }
                            } else {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "line {}",
                                        parser::cursor_line(&buffer.text, cursor_index) + 1
                                    ))
                                    .small()
                                    .color(p.weak),
                                );
                            }

                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                let (file_glyph, file_color) =
                                    crate::theme::file_icon(&buffer.path, is_active_env, &p);
                                ui.label(
                                    crate::icons::rich(ui.ctx(), file_glyph)
                                        .size(14.0)
                                        .color(file_color),
                                );
                                let full_display = buffer.path.display().to_string();
                                let mut path_job = egui::text::LayoutJob::default();
                                let body_font = egui::TextStyle::Body.resolve(ui.style());
                                if let Some(parent) = buffer
                                    .path
                                    .parent()
                                    .filter(|parent| !parent.as_os_str().is_empty())
                                    && let Some(file_name) = buffer.path.file_name()
                                {
                                    path_job.append(
                                        &format!("{}/", parent.display()),
                                        0.0,
                                        egui::TextFormat::simple(body_font.clone(), p.weak),
                                    );
                                    path_job.append(
                                        &file_name.to_string_lossy(),
                                        0.0,
                                        egui::TextFormat::simple(body_font, p.text),
                                    );
                                } else {
                                    path_job.append(
                                        &full_display,
                                        0.0,
                                        egui::TextFormat::simple(body_font, p.text),
                                    );
                                }
                                ui.add(egui::Label::new(path_job).truncate())
                                    .on_hover_text(&full_display);
                                if buffer_dirty {
                                    crate::theme::pill(
                                        ui,
                                        "Modified",
                                        p.warning,
                                        p.tint(p.warning, if p.dark { 40 } else { 28 }),
                                    )
                                    .on_hover_text(
                                        "Saves when switching files or closing the window",
                                    );
                                }
                            });
                        });
                    });
                    if let Some(error) = &env_names_error {
                        ui.colored_label(p.danger, error);
                    }
                    ui.add_space(2.0);
                    crate::theme::hairline(ui, &p);
                    ui.add_space(4.0);
                    if is_http && self.cards.mode == EditorViewMode::Cards {
                        let doc = cached_doc
                            .unwrap_or_else(|| Arc::new(parser::parse_document(&buffer.text)));
                        let pinned_blocks = self.state.pinned_indices_for_file(&buffer.path);
                        let sending_block = sending_block_ref
                            .as_ref()
                            .filter(|(path, _)| path == &buffer.path)
                            .map(|(_, idx)| *idx);
                        let card_output = self.cards.show(
                            ui,
                            CardShowContext {
                                root: root.as_deref(),
                                buffer,
                                doc: &doc,
                                raw_cache: &mut self.highlight,
                                known: known_vars.as_deref(),
                                known_rev,
                                cached_responses: &cached_keys,
                                responses_rev,
                                cursor_index: &mut cursor_index,
                                focus_editor: &mut self.focus_editor,
                                any_sending,
                                sending_block,
                                pinned_blocks: &pinned_blocks,
                            },
                        );
                        if let Some((after_index, delta)) = card_output.blocks_inserted {
                            self.state
                                .on_blocks_inserted(&buffer.path, after_index, delta);
                        }
                        if let Some(index) = card_output.renamed_block {
                            let updated_doc = parser::parse_document(&buffer.text);
                            if let Some(block) = updated_doc.blocks.get(index)
                                && self.state.on_block_renamed(&buffer.path, index, block)
                            {
                                pin_renamed = true;
                            }
                        }
                        match card_output.action {
                            Some(CardAction::Send(index)) => {
                                card_send_index = Some(index);
                            }
                            Some(CardAction::TogglePin(index)) => {
                                if let Some(block) = doc.blocks.get(index) {
                                    let pinned = self.state.toggle(&buffer.path, index, block);
                                    pin_toggled = Some(pinned);
                                }
                            }
                            None => {}
                        }
                    } else {
                        egui::ScrollArea::both()
                            .id_salt((&root, &buffer.path))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let id = egui::Id::new((&root, &buffer.path));
                                let raw_jump = self
                                    .pending_raw_jump
                                    .as_ref()
                                    .filter(|jump| jump.path == buffer.path)
                                    .map(|jump| (jump.char_index, jump.line));
                                if let Some((jump_char, _)) = raw_jump {
                                    let mut state =
                                        egui::text_edit::TextEditState::load(ui.ctx(), id)
                                            .unwrap_or_default();
                                    let ccursor = egui::text::CCursor::new(jump_char);
                                    state.cursor.set_char_range(Some(
                                        egui::text::CCursorRange::one(ccursor),
                                    ));
                                    state.store(ui.ctx(), id);
                                }
                                let output = editor::show(
                                    ui,
                                    buffer,
                                    &mut self.highlight,
                                    id,
                                    known_vars.as_deref(),
                                    Some(known_rev),
                                    Some(&cached_keys),
                                    Some(responses_rev),
                                );
                                if let Some((jump_char, jump_line)) = raw_jump {
                                    output.response.request_focus();
                                    cursor_index = jump_char;
                                    if let Some(row) = output.galley.rows.get(jump_line) {
                                        let row_rect =
                                            row.rect().translate(output.galley_pos.to_vec2());
                                        ui.scroll_to_rect(row_rect, Some(egui::Align::Center));
                                    }
                                    self.pending_raw_jump = None;
                                    self.focus_editor = false;
                                } else {
                                    if let Some(range) = output.cursor_range {
                                        cursor_index = range.primary.index.0;
                                    }
                                    if self.focus_editor {
                                        output.response.request_focus();
                                        self.focus_editor = false;
                                    }
                                }
                            });
                    }
                } else {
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
                            egui::RichText::new("Select a text file in the explorer to edit it.")
                                .color(p.weak),
                        );
                        ui.add_space(14.0);
                        ui.label(
                            egui::RichText::new("Ctrl+O: open folder    Ctrl+P: find file    Ctrl+S: save    Ctrl+Enter: send request")
                                .small()
                                .color(p.weak),
                        );
                        ui.label(
                            egui::RichText::new("Changes are saved when switching files, switching workspaces, or closing the window.")
                                .small()
                                .color(p.weak),
                        );
                    });
                }
            });
        self.workspace.set_cursor_index(cursor_index);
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

        if let Some(path) = &mut self.open_path {
            let mut open = false;
            let mut cancel =
                ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            egui::Window::new("Open workspace path")
                .collapsible(false)
                .resizable(false)
                .frame(crate::theme::modal_frame(&p))
                .show(&ctx, |ui| {
                    ui.label(
                        egui::RichText::new(
                            "Enter a folder path (absolute, or relative to the launch directory).",
                        )
                        .color(p.weak),
                    );
                    let response = ui.add(egui::TextEdit::singleline(path).desired_width(480.0));
                    if !response.has_focus() && ctx.memory(|memory| memory.focused().is_none()) {
                        response.request_focus();
                    }
                    open = response.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        open |= ui.add(crate::theme::primary(&p, "Open")).clicked();
                        cancel |= ui.button("Cancel").clicked();
                    });
                });
            if open {
                let path = PathBuf::from(path.as_str());
                let result = if path.as_os_str().is_empty() {
                    Err(anyhow::anyhow!("Enter a workspace folder path"))
                } else {
                    self.open_workspace(&path)
                };
                if result.is_ok() {
                    self.open_path = None;
                }
                self.report(result, "Workspace opened");
            } else if cancel {
                self.open_path = None;
            }
        }

        if self.close_failed {
            egui::Window::new("Could not save before closing")
                .collapsible(false)
                .resizable(false)
                .frame(crate::theme::modal_frame(&p))
                .show(&ctx, |ui| {
                    ui.label(
                        egui::RichText::new(
                            "Your edits are still in the buffer. Keep editing to recover them,",
                        )
                        .color(p.text),
                    );
                    ui.label(
                        egui::RichText::new("or explicitly discard them to close Posterman.")
                            .color(p.text),
                    );
                    ui.add_space(4.0);
                    if ui.button("Copy buffer to clipboard").clicked()
                        && let Some(buffer) = self.workspace.buffer()
                    {
                        ctx.copy_text(buffer.text.clone());
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.add(crate::theme::primary(&p, "Keep editing")).clicked() {
                            self.close_failed = false;
                        }
                        if ui
                            .add(crate::theme::danger(&p, "Discard edits and close"))
                            .clicked()
                        {
                            self.discard_on_exit = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                });
        }
        if self.show_cached && !self.workspace.cached_responses().is_empty() && !modal_open {
            let mut close = ui.input(|input| input.key_pressed(egui::Key::Escape));
            let mut clear_all = false;
            let mut remove_entry: Option<(PathBuf, String)> = None;
            let entries: Vec<(PathBuf, String, u16)> = self
                .workspace
                .cached_responses()
                .iter()
                .map(|(path, id, response)| (path.to_path_buf(), id.to_owned(), response.status))
                .collect();
            egui::Window::new("Cached responses")
                .collapsible(false)
                .resizable(false)
                .frame(crate::theme::modal_frame(&p))
                .show(&ctx, |ui| {
                    ui.label(
                        egui::RichText::new(
                            "In-memory responses from # @name requests (never saved to disk).",
                        )
                        .small()
                        .color(p.weak),
                    );
                    ui.add_space(4.0);
                    for (path, id, status) in &entries {
                        ui.horizontal(|ui| {
                            let color = crate::theme::status_color(*status, &p);
                            crate::theme::pill(
                                ui,
                                status.to_string(),
                                color,
                                p.tint(color, if p.dark { 44 } else { 30 }),
                            );
                            let label = format!(
                                "{}#{id}",
                                posterman_core::response_ref::display_posix_path(path)
                            );
                            ui.label(egui::RichText::new(&label).monospace().color(p.text));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .small_button("×")
                                        .on_hover_text(format!("Remove cached @{id}"))
                                        .clicked()
                                    {
                                        remove_entry = Some((path.clone(), id.clone()));
                                    }
                                },
                            );
                        });
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.add(crate::theme::danger(&p, "Clear all")).clicked() {
                            clear_all = true;
                        }
                        if ui.button("Close").clicked() {
                            close = true;
                        }
                    });
                });
            if clear_all {
                self.workspace.clear_cached_responses();
                self.show_cached = false;
                self.status = "Cached responses cleared".into();
                ctx.request_repaint();
            } else if let Some((path, id)) = remove_entry {
                self.workspace.remove_cached_response(&path, &id);
                if self.workspace.cached_responses().is_empty() {
                    self.show_cached = false;
                }
                self.status = format!("Removed cached @{id}");
                ctx.request_repaint();
            } else if close {
                self.show_cached = false;
            }
        }
        self.show_navigation_dialogs(&ctx);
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
        app.finder.as_mut().unwrap().set_query("b.http".into());
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            app.show_navigation_dialogs(ui.ctx())
        })
        .textures_delta
        .clear();
        ctx.run_ui(key_input(egui::Key::Enter), |ui| {
            app.show_navigation_dialogs(ui.ctx())
        })
        .textures_delta
        .clear();
        assert!(app.finder.is_none());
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
            app.show_navigation_dialogs(ui.ctx())
        })
        .textures_delta
        .clear();
        ctx.run_ui(key_input(egui::Key::Escape), |ui| {
            app.show_navigation_dialogs(ui.ctx())
        })
        .textures_delta
        .clear();
        assert!(app.finder.is_none());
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
        app.finder.as_mut().unwrap().set_query("b.http".into());
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            app.show_navigation_dialogs(ui.ctx())
        })
        .textures_delta
        .clear();
        ctx.run_ui(key_input(egui::Key::Enter), |ui| {
            app.show_navigation_dialogs(ui.ctx())
        })
        .textures_delta
        .clear();
        assert!(
            app.finder
                .as_ref()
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
        app.finder.as_mut().unwrap().set_query("ignored".into());
        assert!(app.finder.as_ref().unwrap().selected_path().is_none());
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            app.show_navigation_dialogs(ui.ctx())
        })
        .textures_delta
        .clear();
        for query in ["binary.bin", "b.http"] {
            if query == "b.http" {
                fs::remove_file(dir.path().join("b.http")).unwrap();
            }
            app.finder.as_mut().unwrap().set_query(query.into());
            ctx.run_ui(key_input(egui::Key::Enter), |ui| {
                app.show_navigation_dialogs(ui.ctx())
            })
            .textures_delta
            .clear();
            assert!(app.finder.as_ref().unwrap().error.is_some());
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
        assert!(app.file_dialog.is_some());
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            app.show_navigation_dialogs(ui.ctx())
        })
        .textures_delta
        .clear();
        ctx.run_ui(key_input(egui::Key::Escape), |ui| {
            app.show_navigation_dialogs(ui.ctx())
        })
        .textures_delta
        .clear();
        assert!(app.file_dialog.is_none());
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
            assert!(app.file_dialog.is_none());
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
        assert!(app.file_dialog.is_none());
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
        app.toggle_finder();
        app.file_dialog = Some(FileDialog::delete(ticket.clone()));
        let next = tempfile::tempdir().unwrap();
        fs::write(next.path().join("a.http"), "new workspace").unwrap();
        app.open_workspace(next.path()).unwrap();
        assert!(app.finder.is_none());
        assert!(app.file_dialog.is_none());
        assert!(app.workspace.delete_file(&ticket).is_err());
        assert_eq!(
            fs::read_to_string(next.path().join("a.http")).unwrap(),
            "new workspace"
        );
        assert!(dir.path().join("a.http").exists());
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
                modifiers: egui::Modifiers::CTRL,
            }],
            ..Default::default()
        };
        ctx.run_ui(input, |ui| app.show(ui)).textures_delta.clear();
        assert!(app.finder.is_some());
        ctx.run_ui(egui::RawInput::default(), |ui| app.show(ui))
            .textures_delta
            .clear();
        let input = egui::RawInput {
            events: vec![egui::Event::Text("b.http".into())],
            ..Default::default()
        };
        ctx.run_ui(input, |ui| app.show(ui)).textures_delta.clear();
        assert_eq!(
            app.finder.as_ref().unwrap().selected_path(),
            Some(Path::new("b.http"))
        );
        ctx.run_ui(key_input(egui::Key::Enter), |ui| app.show(ui))
            .textures_delta
            .clear();
        assert!(app.finder.is_none());
        assert_eq!(app.workspace.buffer().unwrap().path, Path::new("b.http"));
        assert_eq!(app.workspace.buffer().unwrap().text, "GET /b\n");
        assert!(!app.workspace.buffer().unwrap().is_dirty());
    }
}

#[cfg(test)]
mod ui_tests;
