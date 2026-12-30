mod edits;
mod header;
mod headers_table;
mod preamble;
mod scripts;
mod state;
mod structured;

use edits::{PendingEdit, apply_pending_edits};
pub use scripts::{CardScripts, HookChange, HookEdit, ScriptRunMode};
pub use state::{BlockId, EditorViewMode, FileCardState};

use crate::{
    completion_popup::CompletionPopupState,
    editor::{self, HighlightCache},
    theme::{self, ButtonTone, Palette, Tip as _},
    variable_tooltip::LazyVariables,
};
use eframe::egui;
use reqdeck_core::{
    contains_ascii_case_insensitive,
    editor::EditorBuffer,
    fs_safe::PathMutation,
    highlight::ResponseHighlightContext,
    parser::{self, Document, RequestBlock},
    script::ScriptLocation,
};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};

use header::CardHeaderParams;
use scripts::CardTab;

/// Immutable per-frame environment shared across preamble, card bodies, header tables,
/// and multiline card editors.
#[derive(Clone, Copy)]
struct CardRenderEnv<'a> {
    root: Option<&'a Path>,
    buffer_path: &'a Path,
    buffer_rev: u64,
    source: &'a str,
    known: Option<&'a BTreeSet<String>>,
    known_rev: u64,
    variables: Option<&'a LazyVariables>,
    response_highlight: ResponseHighlightContext<'a>,
    responses_rev: u64,
    current_frame: u64,
    doc: &'a Document,
    scripts: CardScripts<'a>,
}

/// Per-card immutable identity/state passed into expanded card body renderers.
#[derive(Clone, Copy)]
struct CardBlockView<'a> {
    block_id: BlockId,
    block: &'a RequestBlock,
    is_active: bool,
}

/// Mutable per-frame state shared across preamble and expanded card bodies.
struct CardFrameState<'a> {
    file_state: &'a mut FileCardState,
    caches: &'a mut HashMap<egui::Id, (u64, HighlightCache)>,
    hook_editors: &'a mut HashMap<egui::Id, scripts::HookEditor>,
    hook_edits: &'a mut Vec<HookEdit>,
    completion: &'a mut CompletionPopupState,
    api_ref_filter: &'a mut String,
    cursor_index: &'a mut usize,
    pending_focus_block: &'a mut Option<BlockId>,
    focus_editor: &'a mut bool,
    pending_edits: &'a mut Vec<PendingEdit>,
    /// Action requested from inside a card body.
    action: &'a mut Option<CardAction>,
}

impl CardFrameState<'_> {
    fn activate_block(&mut self, env: CardRenderEnv<'_>, block_id: BlockId, byte_offset: usize) {
        self.file_state.activate_block(
            self.cursor_index,
            env.buffer_rev,
            env.source,
            block_id,
            byte_offset,
        );
    }
}

/// What an inline field in a card header edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RenameTarget {
    Title,
    /// The `# @name` of the request.
    RequestId,
}

pub(super) struct RenameState {
    pub path: PathBuf,
    pub block_id: BlockId,
    pub target: RenameTarget,
    pub draft: String,
    pub initial: String,
    pub needs_focus: bool,
}

#[derive(Default)]
pub struct CardViewState {
    per_file: HashMap<PathBuf, FileCardState>,
    caches: HashMap<egui::Id, (u64, HighlightCache)>,
    hook_editors: HashMap<egui::Id, scripts::HookEditor>,
    /// Search text of the script API reference.
    api_ref_filter: String,
    frame_counter: u64,
    cached_file: Option<(Option<PathBuf>, PathBuf)>,
    pending_focus_block: Option<BlockId>,
    pending_scroll_block: Option<BlockId>,
    renaming: Option<RenameState>,
    /// Tracks the previous click on a card title (including pointer position) so
    /// double-clicking in place on the title still triggers inline rename even when
    /// click 1 hides/shows the method pill and shifts the title horizontally, while
    /// clicks elsewhere on the header never falsely trigger rename.
    last_title_click: Option<(PathBuf, BlockId, f64, egui::Pos2)>,
}

pub enum CardAction {
    Send(usize),
    TogglePin(usize),
    CopyCurl { index: usize, resolve: bool },
    OpenImportCurl,
    CreateScript,
    OpenScript(ScriptLocation),
    DiscardScriptEdits,
}

/// Structural request-block mutations produced by Cards view edits so `ReqDeckApp`
/// synchronizes pins and caches through a single handler.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockMutation {
    /// New `###` blocks were inserted after `after_index` (or prepended before index 0 when `None`).
    Inserted {
        after_index: Option<usize>,
        delta: usize,
    },
    /// The `###` heading of block `index` was renamed inline.
    Renamed { index: usize },
    /// `# @name <id>` was added to block `index`, which had no name.
    Named { index: usize, id: String },
}

#[derive(Default)]
pub struct CardShowOutput {
    pub action: Option<CardAction>,
    /// `# @name` rename committed from a card header in this frame (kept separate from `action`
    /// so blurring onto Send / Pin / OpenScript never drops the clicked button).
    pub set_request_id: Option<(usize, String)>,
    pub mutations: Vec<BlockMutation>,
    /// Edits to the paired script, made in this frame.
    pub hook_edits: Vec<HookEdit>,
}

pub struct CardShowContext<'a> {
    pub root: Option<&'a Path>,
    pub buffer: &'a mut EditorBuffer,
    pub doc: &'a Document,
    pub raw_editor: &'a mut crate::code_editor::state::CodeEditorState,
    pub known: Option<&'a BTreeSet<String>>,
    pub known_rev: u64,
    pub variables: Option<&'a LazyVariables>,
    pub cached_responses: &'a BTreeSet<(PathBuf, String)>,
    pub responses_rev: u64,
    pub cursor_index: &'a mut usize,
    pub focus_editor: &'a mut bool,
    pub any_sending: bool,
    pub sending_block: Option<usize>,
    pub pinned_blocks: &'a BTreeSet<usize>,
    pub raw_word_wrap: bool,
    pub can_create_script: bool,
    pub scripts: CardScripts<'a>,
    pub completion: &'a mut CompletionPopupState,
}

impl CardViewState {
    pub fn clear(&mut self) {
        self.per_file.clear();
        self.caches.clear();
        self.hook_editors.clear();
        self.cached_file = None;
        self.pending_focus_block = None;
        self.pending_scroll_block = None;
        self.renaming = None;
        self.last_title_click = None;
    }

    pub fn on_file_opened(&mut self, path: &Path) {
        if let Some(state) = self.per_file.get_mut(path) {
            state.raw_fallback = false;
        }
        self.pending_focus_block = None;
        self.pending_scroll_block = None;
        self.renaming = None;
        self.last_title_click = None;
    }

    pub fn jump_to_block(&mut self, path: &Path, block_index: usize, block: &RequestBlock) {
        let state = self.per_file.entry(path.to_path_buf()).or_default();
        state.initialized = true;
        state.raw_fallback = false;
        if !block_matches_filter(block, &state.filter) {
            state.filter.clear();
        }
        let id = state.ensure_id(block_index);
        state.set_id_expanded(id, true);
        state.set_active_id(Some(id));
        self.pending_focus_block = None;
        self.pending_scroll_block = Some(id);
        self.renaming = None;
        self.last_title_click = None;
    }

    pub fn apply_path_mutation(&mut self, mutation: PathMutation<'_>) {
        if mutation.is_noop() {
            return;
        }
        match mutation {
            PathMutation::FileDeleted(_) | PathMutation::DirDeleted(_) => {
                self.per_file
                    .retain(|key, _| !mutation.matches_deleted(key));
            }
            PathMutation::FileRenamed { .. } | PathMutation::DirRenamed { .. } => {
                let mut migrated = Vec::new();
                self.per_file.retain(|key, value| {
                    if let Some(next) = mutation.rewrite(key) {
                        migrated.push((next, std::mem::take(value)));
                        false
                    } else {
                        true
                    }
                });
                for (key, value) in migrated {
                    self.per_file.insert(key, value);
                }
            }
        }
        if self
            .renaming
            .as_ref()
            .is_some_and(|r| mutation.affects(&r.path))
        {
            self.renaming = None;
        }
        if self
            .cached_file
            .as_ref()
            .is_some_and(|(_, path)| mutation.affects(path))
        {
            self.caches.clear();
            self.hook_editors.clear();
            self.cached_file = None;
        }
    }

    /// Commit any active inline title rename for `path` into `text`, returning the renamed block
    /// index if `text` changed.
    pub fn commit_active_rename(&mut self, path: &Path, text: &mut String) -> Option<usize> {
        if (self.renaming.as_ref()).is_some_and(|state| state.target == RenameTarget::RequestId) {
            // Its field stays open until it is committed or cancelled.
            return None;
        }
        let state = self.renaming.take()?;
        if state.path != path || state.draft == state.initial {
            return None;
        }
        let block_index = self.per_file.get(path)?.index_of(state.block_id)?;
        let doc = parser::parse_document(text);
        let block = doc.blocks.get(block_index)?;
        parser::rename_block(text, block, &state.draft).then_some(block_index)
    }

    /// Close an open inline `@name` field when leaving Cards view so it cannot remain stuck open.
    pub fn cancel_request_id_rename(&mut self) {
        if self
            .renaming
            .as_ref()
            .is_some_and(|state| state.target == RenameTarget::RequestId)
        {
            self.renaming = None;
        }
    }

    /// Stable runtime id for the block at `index` in `path`, creating ids as needed.
    ///
    /// Used by the session-scoped response panel cache so a response follows its request
    /// block across insertions and reorders, in Cards view and Raw view alike. Ids are
    /// never truncated here; [`FileCardState::sync_block_count`] prunes them while cards
    /// are rendered.
    pub fn stable_block_id(&mut self, path: &Path, index: usize) -> BlockId {
        self.per_file
            .entry(path.to_path_buf())
            .or_default()
            .ensure_id(index)
    }

    pub fn active_block(&self, path: &Path) -> Option<usize> {
        self.per_file
            .get(path)
            .and_then(FileCardState::active_block_index)
    }

    pub fn is_raw_fallback(&self, path: &Path) -> bool {
        self.per_file
            .get(path)
            .is_some_and(|state| state.raw_fallback)
    }

    pub fn exit_raw_fallback(&mut self, path: &Path) {
        if let Some(state) = self.per_file.get_mut(path) {
            state.raw_fallback = false;
        }
    }

    #[cfg(test)]
    pub fn file_state(&self, path: &Path) -> Option<&FileCardState> {
        self.per_file.get(path)
    }

    fn ensure_cache_file(&mut self, root: Option<&Path>, path: &Path) {
        let key = (root.map(Path::to_path_buf), path.to_path_buf());
        if self.cached_file.as_ref() != Some(&key) {
            self.caches.clear();
            self.hook_editors.clear();
            self.cached_file = Some(key);
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, ctx: CardShowContext<'_>) -> CardShowOutput {
        let p = Palette::of(ui.ctx());
        self.frame_counter = self.frame_counter.wrapping_add(1);
        let current_frame = self.frame_counter;
        let CardShowContext {
            root,
            buffer,
            doc,
            raw_editor,
            known,
            known_rev,
            variables,
            cached_responses,
            responses_rev,
            cursor_index,
            focus_editor,
            any_sending,
            sending_block,
            pinned_blocks,
            raw_word_wrap,
            can_create_script,
            scripts,
            completion,
        } = ctx;

        self.ensure_cache_file(root, buffer.path());
        let buffer_rev = buffer.revision();
        let raw_id = egui::Id::unique((root, buffer.path()));
        let raw_has_focus = ui.ctx().memory(|memory| memory.has_focus(raw_id));

        let file_state = self
            .per_file
            .entry(buffer.path().to_path_buf())
            .or_default();
        sync_file_state(file_state, doc, buffer_rev, raw_has_focus, *focus_editor);

        if file_state.raw_fallback {
            self.renaming = None;
            completion.close();
            let action = show_raw_fallback(
                ui,
                &p,
                file_state,
                &mut self.pending_focus_block,
                RawFallbackCtx {
                    root,
                    raw_id,
                    buffer,
                    doc,
                    raw_editor,
                    known,
                    known_rev,
                    variables,
                    cached_responses,
                    responses_rev,
                    cursor_index,
                    focus_editor,
                    raw_word_wrap,
                    can_create_script,
                },
            );
            return CardShowOutput {
                action,
                set_request_id: None,
                mutations: Vec::new(),
                hook_edits: Vec::new(),
            };
        }

        let matching = matching_block_indices(file_state, doc, buffer_rev);
        if self.renaming.as_ref().is_some_and(|r| {
            r.path.as_path() != buffer.path()
                || file_state
                    .index_of(r.block_id)
                    .is_none_or(|idx| idx >= doc.blocks.len() || !matching.contains(&idx))
        }) {
            self.renaming = None;
        }

        let mut pending_edits: Vec<PendingEdit> = Vec::new();
        let can_expand = matching
            .iter()
            .any(|&idx| !file_state.is_block_expanded(idx))
            || (file_state.filter.trim().is_empty()
                && doc.preamble.is_some()
                && !file_state.preamble_expanded);
        let can_collapse = matching
            .iter()
            .any(|&idx| file_state.is_block_expanded(idx))
            || file_state.preamble_expanded;

        let mut toolbar_action = None;
        show_cards_toolbar(
            ui,
            &CardsToolbarCtx {
                root,
                buffer_path: buffer.path(),
                total: doc.blocks.len(),
                can_create_script,
                has_preamble: doc.preamble.is_some(),
                matching: &matching,
                can_expand,
                can_collapse,
            },
            file_state,
            &mut pending_edits,
            &mut toolbar_action,
            &p,
        );
        ui.add_space(12.0);

        let env = CardRenderEnv {
            root,
            buffer_path: buffer.path(),
            buffer_rev,
            source: buffer.text(),
            known,
            known_rev,
            variables,
            response_highlight: ResponseHighlightContext {
                current_file: buffer.path(),
                cached_responses,
            },
            responses_rev,
            current_frame,
            doc,
            scripts,
        };
        let show_preamble = doc.preamble.as_ref().is_some_and(|preamble| {
            let query = file_state.filter.trim();
            query.is_empty()
                || preamble
                    .variable_names
                    .iter()
                    .any(|name| contains_ascii_case_insensitive(name, query))
        });

        let mut body_action = None;
        let mut hook_edits = Vec::new();
        let mut frame_state = CardFrameState {
            file_state,
            caches: &mut self.caches,
            hook_editors: &mut self.hook_editors,
            hook_edits: &mut hook_edits,
            completion,
            api_ref_filter: &mut self.api_ref_filter,
            cursor_index,
            pending_focus_block: &mut self.pending_focus_block,
            focus_editor,
            pending_edits: &mut pending_edits,
            action: &mut body_action,
        };
        let mut frame_out = CardListOutcome::default();
        let now = ui.input(|i| i.time);

        egui::ScrollArea::vertical()
            .id_salt(("cards_vscroll", root, buffer.path()))
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let scroll_origin_y = ui.cursor().top();
                if show_preamble && let Some(preamble_doc) = &doc.preamble {
                    preamble::show_preamble_card(ui, &p, env, &mut frame_state, preamble_doc);
                }

                if matching.is_empty() {
                    if theme::empty_state(
                        ui,
                        "No matching requests",
                        Some("Try a different name, method, or URL."),
                        Some("Clear filter"),
                        &p,
                    ) {
                        frame_state.file_state.filter.clear();
                    }
                } else {
                    let list_ctx = CardListRenderCtx {
                        viewport,
                        scroll_origin_y,
                        enable_culling: matching.len() > 20,
                        any_sending,
                        sending_block,
                        pinned_blocks,
                        now,
                    };
                    for &index in &matching {
                        let mut list_ui = CardListUiState {
                            frame: &mut frame_state,
                            pending_scroll_block: &mut self.pending_scroll_block,
                            renaming: &mut self.renaming,
                            last_title_click: &mut self.last_title_click,
                            out: &mut frame_out,
                        };
                        show_card_item(
                            ui,
                            &p,
                            env,
                            &list_ctx,
                            index,
                            &doc.blocks[index],
                            &mut list_ui,
                        );
                    }
                }
                ui.add_space(8.0);
            });

        // Evict stale highlight caches for collapsed cards / removed headers.
        self.caches
            .retain(|_, (last_frame, _)| current_frame.saturating_sub(*last_frame) <= 2);
        scripts::evict_hidden_editors(&mut self.hook_editors, current_frame, completion);

        // Clear any unconsumed focus request (e.g. when a multi-request file opens collapsed).
        *focus_editor = false;

        let mutations = apply_frame_edits(
            ui.ctx(),
            buffer,
            doc,
            file_state,
            FrameEditsState {
                pending_edits,
                renaming: &mut self.renaming,
                pending_focus_block: &mut self.pending_focus_block,
                cursor_index,
                frame_out: &frame_out,
            },
        );

        CardShowOutput {
            action: frame_out.action.or(body_action).or(toolbar_action),
            set_request_id: frame_out.set_request_id,
            mutations,
            hook_edits,
        }
    }
}

fn sync_file_state(
    file_state: &mut FileCardState,
    doc: &Document,
    buffer_rev: u64,
    raw_has_focus: bool,
    focus_editor: bool,
) {
    if file_state
        .last_cards_rev
        .is_some_and(|rev| rev != buffer_rev)
    {
        file_state.drafts.clear();
    }
    if !file_state.initialized {
        file_state.initialized = true;
        file_state.sync_block_count(doc.blocks.len());
        match doc.blocks.len() {
            0 => {
                file_state.raw_fallback = true;
                file_state.set_active_id(None);
            }
            1 => {
                file_state.raw_fallback = false;
                file_state.set_block_expanded(0, true);
                file_state.set_active_block(Some(0));
            }
            _ => {
                file_state.raw_fallback = false;
                file_state.preamble_expanded = false;
                file_state.expanded_blocks.clear();
                file_state.set_active_block(Some(0));
            }
        }
    } else if doc.blocks.is_empty() {
        file_state.sync_block_count(0);
        file_state.raw_fallback = true;
        file_state.set_active_id(None);
    } else if file_state.raw_fallback && !raw_has_focus && !focus_editor {
        file_state.sync_block_count(doc.blocks.len());
        file_state.raw_fallback = false;
        if file_state.expanded_blocks.is_empty() && doc.blocks.len() == 1 {
            file_state.set_block_expanded(0, true);
        }
        if file_state.active_block.is_none() {
            file_state.set_active_block(Some(0));
        }
    } else {
        file_state.sync_block_count(doc.blocks.len());
    }
}

fn matching_block_indices(
    file_state: &mut FileCardState,
    doc: &Document,
    buffer_rev: u64,
) -> Vec<usize> {
    let needs_rebuild = file_state
        .cached_matching
        .as_ref()
        .is_none_or(|(rev, filter, _)| *rev != buffer_rev || filter != &file_state.filter);
    if needs_rebuild {
        let computed: Vec<usize> = doc
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(index, block)| {
                block_matches_filter(block, &file_state.filter).then_some(index)
            })
            .collect();
        file_state.cached_matching = Some((buffer_rev, file_state.filter.clone(), computed));
    }
    file_state
        .cached_matching
        .as_ref()
        .map(|(_, _, list)| list.clone())
        .unwrap_or_default()
}

struct RawFallbackCtx<'a> {
    root: Option<&'a Path>,
    raw_id: egui::Id,
    buffer: &'a mut EditorBuffer,
    doc: &'a Document,
    raw_editor: &'a mut crate::code_editor::state::CodeEditorState,
    known: Option<&'a BTreeSet<String>>,
    known_rev: u64,
    variables: Option<&'a LazyVariables>,
    cached_responses: &'a BTreeSet<(PathBuf, String)>,
    responses_rev: u64,
    cursor_index: &'a mut usize,
    focus_editor: &'a mut bool,
    raw_word_wrap: bool,
    can_create_script: bool,
}

fn show_raw_fallback(
    ui: &mut egui::Ui,
    p: &Palette,
    file_state: &mut FileCardState,
    pending_focus_block: &mut Option<BlockId>,
    ctx: RawFallbackCtx<'_>,
) -> Option<CardAction> {
    let mut append_clicked = false;
    let mut action = None;
    ui.horizontal(|ui| {
        ui.set_min_height(theme::CONTROL_HEIGHT);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let toolbar = CardsToolbarCtx {
                root: ctx.root,
                buffer_path: ctx.buffer.path(),
                total: ctx.doc.blocks.len(),
                has_preamble: false,
                can_create_script: ctx.can_create_script,
                matching: &[],
                can_expand: false,
                can_collapse: false,
            };
            show_cards_menu(ui, &toolbar, None, &mut action, p);
            append_clicked = show_add_request_button(ui, p);
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new("Type a request, or add one.").color(p.weak),
                    )
                    .selectable(false)
                    .truncate(),
                );
            });
        });
    });
    ui.add_space(12.0);
    let scroll = if ctx.raw_word_wrap {
        egui::ScrollArea::vertical()
    } else {
        egui::ScrollArea::both()
    };
    scroll
        .id_salt((ctx.root, ctx.buffer.path()))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if *ctx.focus_editor {
                ctx.raw_editor.request_focus = true;
                *ctx.focus_editor = false;
            }
            let _output = crate::code_editor::show_with_tooltip(
                ui,
                ctx.buffer,
                ctx.raw_editor,
                ctx.raw_id,
                editor::EditorHighlightContext {
                    known: ctx.known,
                    known_rev: Some(ctx.known_rev),
                    cached_responses: Some(ctx.cached_responses),
                    responses_rev: Some(ctx.responses_rev),
                    word_wrap: ctx.raw_word_wrap,
                },
                ctx.variables,
            );
            *ctx.cursor_index = ctx.raw_editor.head_char_index(ctx.buffer);
        });
    if append_clicked {
        let new_idx = ctx
            .buffer
            .edit_text(|text| parser::append_request(text, "New request"));
        file_state.filter.clear();
        file_state.raw_fallback = false;
        let new_id = file_state.ensure_id(new_idx);
        file_state.set_id_expanded(new_id, true);
        activate_appended_block(file_state, ctx.buffer, ctx.cursor_index, new_idx, new_id);
        *pending_focus_block = Some(new_id);
        ui.ctx().request_repaint();
    }
    file_state.drafts.clear();
    file_state.last_cards_rev = Some(ctx.buffer.revision());
    action
}

/// Vertical space between request cards.
const CARD_GAP: f32 = 8.0;

struct CardListRenderCtx<'a> {
    viewport: egui::Rect,
    scroll_origin_y: f32,
    enable_culling: bool,
    any_sending: bool,
    sending_block: Option<usize>,
    pinned_blocks: &'a BTreeSet<usize>,
    now: f64,
}

#[derive(Default)]
struct CardListOutcome {
    action: Option<CardAction>,
    set_request_id: Option<(usize, String)>,
    start_rename: Option<(BlockId, RenameTarget)>,
    commit_rename: bool,
    cancel_rename: bool,
}

fn activate_appended_block(
    file_state: &mut FileCardState,
    buffer: &EditorBuffer,
    cursor_index: &mut usize,
    new_idx: usize,
    new_id: BlockId,
) {
    let fresh = parser::parse_document(buffer.text());
    let byte_start = fresh
        .blocks
        .get(new_idx)
        .map_or(buffer.text().len(), |block| block.bytes.start);
    file_state.activate_block(
        cursor_index,
        buffer.revision(),
        buffer.text(),
        new_id,
        byte_start,
    );
}

struct CardListUiState<'a, 'b> {
    frame: &'a mut CardFrameState<'b>,
    pending_scroll_block: &'a mut Option<BlockId>,
    renaming: &'a mut Option<RenameState>,
    last_title_click: &'a mut Option<(PathBuf, BlockId, f64, egui::Pos2)>,
    out: &'a mut CardListOutcome,
}

fn show_card_item(
    ui: &mut egui::Ui,
    p: &Palette,
    env: CardRenderEnv<'_>,
    list: &CardListRenderCtx<'_>,
    index: usize,
    block: &RequestBlock,
    ui_state: &mut CardListUiState<'_, '_>,
) {
    let state = &mut *ui_state.frame;
    let pending_scroll_block = &mut *ui_state.pending_scroll_block;
    let renaming = &mut *ui_state.renaming;
    let last_title_click = &mut *ui_state.last_title_click;
    let out = &mut *ui_state.out;
    let block_id = state.file_state.ensure_id(index);
    let is_expanded = state.file_state.is_id_expanded(block_id);
    let is_active = state.file_state.active_block == Some(block_id);
    let is_sending = list.sending_block == Some(index);
    let is_pinned = list.pinned_blocks.contains(&index);
    let renaming_target = renaming
        .as_ref()
        .filter(|r| r.block_id == block_id)
        .map(|r| r.target);

    if list.enable_culling
        && renaming_target.is_none()
        && *pending_scroll_block != Some(block_id)
        && *state.pending_focus_block != Some(block_id)
        && !(*state.focus_editor && is_active)
        && (!is_expanded || !is_active)
    {
        let est_h = if is_expanded {
            let default_h = if state.file_state.expanded_card_height > 0.0 {
                state.file_state.expanded_card_height
            } else {
                180.0
            };
            state
                .file_state
                .expanded_card_heights
                .get(&block_id)
                .copied()
                .unwrap_or(default_h)
        } else {
            let default_h = if state.file_state.collapsed_card_height > 0.0 {
                state.file_state.collapsed_card_height
            } else {
                44.0 + CARD_GAP
            };
            state
                .file_state
                .card_heights
                .get(&block_id)
                .copied()
                .unwrap_or(default_h)
        };
        let rel_y = ui.cursor().top() - list.scroll_origin_y;
        let overscan = 250.0_f32;
        if rel_y + est_h < list.viewport.min.y - overscan || rel_y > list.viewport.max.y + overscan
        {
            ui.allocate_space(egui::vec2(ui.available_width().max(1.0), est_h));
            return;
        }
    }

    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let card_scope = ui.scope_builder(
        egui::UiBuilder::new()
            .id_salt(("card_box", env.root, env.buffer_path, block_id))
            .sense(egui::Sense::hover()),
        |ui| {
            theme::card_container_frame(is_expanded).show(ui, |ui| {
                let hdr = header::show_card_header(
                    ui,
                    p,
                    CardHeaderParams {
                        root: env.root,
                        buffer_path: env.buffer_path,
                        index,
                        block_id,
                        block,
                        is_active,
                        is_expanded,
                        is_sending,
                        any_sending: list.any_sending,
                        is_pinned,
                        renaming_target,
                        doc: env.doc,
                        scripts: env.scripts,
                        has_script: env.scripts.has_request(block),
                        cached_responses: env.response_highlight.cached_responses,
                        now: list.now,
                        renaming,
                        last_title_click,
                    },
                );
                if let Some(set_request_id) = hdr.set_request_id {
                    out.set_request_id = Some(set_request_id);
                }
                if let Some(hdr_action) = hdr.action {
                    if matches!(hdr_action, CardAction::Send(_)) {
                        if let Some(focused) = ui.ctx().memory(|m| m.focused()) {
                            ui.ctx().memory_mut(|m| m.surrender_focus(focused));
                        }
                        state.activate_block(env, block_id, block.bytes.start);
                    }
                    out.action = Some(hdr_action);
                }
                if let Some(target) = hdr.start_rename {
                    out.start_rename = Some((block_id, target));
                }
                if hdr.commit_rename {
                    out.commit_rename = true;
                }
                if hdr.cancel_rename {
                    out.cancel_rename = true;
                }
                if hdr.toggled {
                    if let Some(focused) = ui.ctx().memory(|m| m.focused()) {
                        ui.ctx().memory_mut(|m| m.surrender_focus(focused));
                    }
                    state.activate_block(env, block_id, block.bytes.start);
                    state.file_state.set_id_expanded(block_id, !is_expanded);
                }

                if is_expanded {
                    ui.add_space(16.0);
                    let card = CardBlockView {
                        block_id,
                        block,
                        is_active,
                    };
                    match &block.request {
                        Ok(req) => {
                            structured::show_structured_card_body(ui, p, env, state, card, req)
                        }
                        Err(err) => {
                            structured::show_malformed_card_body(ui, p, env, state, card, err)
                        }
                    }
                }
            });
        },
    );
    let card_resp = card_scope.response;
    theme::paint_card_surface(
        ui.painter(),
        bg_idx,
        card_resp.rect,
        is_active,
        card_resp.hovered(),
        p,
    );
    let measured_h = card_resp.rect.height() + CARD_GAP;
    if is_expanded {
        state
            .file_state
            .expanded_card_heights
            .insert(block_id, measured_h);
        state.file_state.expanded_card_height = measured_h;
    } else {
        state.file_state.card_heights.insert(block_id, measured_h);
        state.file_state.collapsed_card_height = measured_h;
    }
    if *pending_scroll_block == Some(block_id) {
        card_resp.scroll_to_me(Some(egui::Align::Center));
        *pending_scroll_block = None;
    }
    ui.add_space(CARD_GAP);
}

struct FrameEditsState<'a> {
    pending_edits: Vec<PendingEdit>,
    renaming: &'a mut Option<RenameState>,
    pending_focus_block: &'a mut Option<BlockId>,
    cursor_index: &'a mut usize,
    frame_out: &'a CardListOutcome,
}

fn apply_frame_edits(
    ctx: &egui::Context,
    buffer: &mut EditorBuffer,
    doc: &Document,
    file_state: &mut FileCardState,
    state: FrameEditsState<'_>,
) -> Vec<BlockMutation> {
    let FrameEditsState {
        pending_edits,
        renaming,
        pending_focus_block,
        cursor_index,
        frame_out,
    } = state;
    let mut committed_rename = None;
    if frame_out.cancel_rename {
        *renaming = None;
        ctx.request_repaint();
    } else if frame_out.commit_rename
        && let Some(state) = renaming.take()
    {
        if state.target == RenameTarget::Title
            && state.draft != state.initial
            && file_state.index_of(state.block_id).is_some()
        {
            committed_rename = Some((state.block_id, state.draft));
        }
        ctx.request_repaint();
    }

    // Apply any slice edits, renames, or appends AFTER rendering all cards so byte ranges in
    // `doc` stay valid throughout the frame.
    let edit_outcome = buffer.edit_text_if_changed(|_, text| {
        let outcome = apply_pending_edits(
            text,
            doc,
            file_state,
            pending_edits,
            committed_rename,
            renaming,
            pending_focus_block,
        );
        let mutated = outcome.buffer_mutated;
        (outcome, mutated)
    });
    let buffer_mutated = edit_outcome.buffer_mutated;

    if let Some((new_idx, new_id)) = edit_outcome.appended_block {
        activate_appended_block(file_state, buffer, cursor_index, new_idx, new_id);
    }

    if let Some((block_id, target)) = frame_out.start_rename
        && let Some(index) = file_state.index_of(block_id)
    {
        let fresh = buffer_mutated.then(|| parser::parse_document(buffer.text()));
        let active_doc = fresh.as_ref().unwrap_or(doc);
        let block = active_doc.blocks.get(index);
        let initial = block
            .and_then(|block| match target {
                RenameTarget::Title => parser::explicit_block_title(buffer.text(), block),
                RenameTarget::RequestId => block.request_id.as_deref(),
            })
            .unwrap_or("")
            .to_owned();
        let byte_start = block.map_or(0, |block| block.bytes.start);
        file_state.activate_block(
            cursor_index,
            buffer.revision(),
            buffer.text(),
            block_id,
            byte_start,
        );
        *renaming = Some(RenameState {
            path: buffer.path().to_path_buf(),
            block_id,
            target,
            draft: initial.clone(),
            initial,
            needs_focus: true,
        });
        ctx.request_repaint();
    } else if buffer_mutated {
        ctx.request_repaint();
    }

    file_state.last_cards_rev = Some(buffer.revision());
    edit_outcome.mutations
}

struct CardsToolbarCtx<'a> {
    root: Option<&'a Path>,
    buffer_path: &'a Path,
    total: usize,
    has_preamble: bool,
    can_create_script: bool,
    matching: &'a [usize],
    can_expand: bool,
    can_collapse: bool,
}

/// Request count or filter on the left, `Add request` and the overflow menu on the right.
fn show_cards_toolbar(
    ui: &mut egui::Ui,
    ctx: &CardsToolbarCtx<'_>,
    file_state: &mut FileCardState,
    pending_edits: &mut Vec<PendingEdit>,
    action: &mut Option<CardAction>,
    p: &Palette,
) {
    ui.horizontal(|ui| {
        ui.set_min_height(theme::CONTROL_HEIGHT);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            show_cards_menu(ui, ctx, Some(file_state), action, p);
            if show_add_request_button(ui, p) {
                pending_edits.push(PendingEdit::Append);
            }
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let filtering = !file_state.filter.trim().is_empty();
                if ctx.total <= 1 && !filtering {
                    ui.label(egui::RichText::new("1 request").color(p.weak));
                    return;
                }
                let shown = format!("{} of {}", ctx.matching.len(), ctx.total);
                theme::inline_filter_bar(
                    ui,
                    &mut file_state.filter,
                    theme::FilterBarConfig {
                        id: egui::Id::unique(("card_filter", ctx.root, ctx.buffer_path)),
                        hint: &format!("Filter {} requests", ctx.total),
                        badge: filtering.then_some((shown.as_str(), p.weak, p.subtle_pill_bg())),
                        clear_label: "×",
                        request_focus: false,
                        dismissible: false,
                        width: Some(ui.available_width().clamp(110.0, 300.0)),
                    },
                    p,
                );
            });
        });
    });
}

fn show_add_request_button(ui: &mut egui::Ui, p: &Palette) -> bool {
    theme::text_button(ui, "Add request", ButtonTone::Secondary, false, true, p)
        .tip("Add a request at the end of this file", None)
        .clicked()
}

/// `⋯` menu of the request list. `file_state` is `None` while there are no cards to expand.
fn show_cards_menu(
    ui: &mut egui::Ui,
    ctx: &CardsToolbarCtx<'_>,
    file_state: Option<&mut FileCardState>,
    action: &mut Option<CardAction>,
    p: &Palette,
) {
    let popup_id = egui::Id::unique("reqdeck_cards_menu");
    theme::more_menu(ui, popup_id, "More request actions", false, p, |ui| {
        if let Some(file_state) = file_state {
            if theme::dropdown_item(ui, "Expand all", None, ctx.can_expand, p).clicked() {
                for &index in ctx.matching {
                    file_state.set_block_expanded(index, true);
                }
                if file_state.filter.trim().is_empty() && ctx.has_preamble {
                    file_state.preamble_expanded = true;
                }
                ui.close();
            }
            if theme::dropdown_item(ui, "Collapse all", None, ctx.can_collapse, p).clicked() {
                for &index in ctx.matching {
                    file_state.set_block_expanded(index, false);
                }
                file_state.preamble_expanded = false;
                ui.close();
            }
            theme::dropdown_divider(ui, p);
        }
        if theme::dropdown_item(ui, "Import cURL…", None, true, p)
            .tip("Paste a cURL command as a request", None)
            .clicked()
        {
            *action = Some(CardAction::OpenImportCurl);
            ui.close();
        }
        if ctx.can_create_script
            && theme::dropdown_item(ui, "Create script…", None, true, p)
                .tip("Add a paired .http.js file with hooks and checks", None)
                .clicked()
        {
            *action = Some(CardAction::CreateScript);
            ui.close();
        }
    });
}

fn block_matches_filter(block: &RequestBlock, filter: &str) -> bool {
    block.matches_filter(filter)
}

#[cfg(test)]
mod tests {
    use super::structured::BlockEditDraft;
    use super::*;
    use structured::{validate_header_name, validate_url_draft};

    #[test]
    fn block_ids_stay_stable_across_insertions_removals_and_reorders() {
        let mut state = FileCardState::default();
        state.sync_block_count(3);
        let id0 = state.block_id(0).unwrap();
        let id1 = state.block_id(1).unwrap();
        let id2 = state.block_id(2).unwrap();

        state.set_id_expanded(id2, true);
        state.set_active_id(Some(id2));
        state.drafts.entry(id2).or_default().url = Some("bad url".into());

        // Splitting block 0 inserts 2 new blocks after index 0; block 2 shifts to index 4
        // while keeping its exact BlockId, expansion, active status, and unsaved draft.
        state.on_blocks_inserted(0, 2);
        assert_eq!(state.block_ids.len(), 5);
        assert_eq!(state.block_id(0), Some(id0));
        assert_eq!(state.block_id(3), Some(id1));
        assert_eq!(state.block_id(4), Some(id2));
        assert!(state.is_block_expanded(1));
        assert!(state.is_block_expanded(2));
        assert!(state.is_block_expanded(4));
        assert_eq!(state.active_block_index(), Some(4));
        assert_eq!(
            state.drafts.get(&id2).unwrap().url.as_deref(),
            Some("bad url")
        );
    }

    #[test]
    fn draft_header_removal_shifts_remaining_indices_without_dropping_unsaved_edits() {
        let mut draft = BlockEditDraft::default();
        draft.header_names.insert(0, "X-Zero".into());
        draft.header_names.insert(1, "Bad:Name".into());
        draft.header_names.insert(2, "X-Two".into());
        draft.header_values.insert(2, "val-2".into());

        draft.remove_header_at(1);
        assert_eq!(
            draft.header_names.get(&0).map(String::as_str),
            Some("X-Zero")
        );
        assert_eq!(
            draft.header_names.get(&1).map(String::as_str),
            Some("X-Two")
        );
        assert!(!draft.header_names.contains_key(&2));
        assert_eq!(
            draft.header_values.get(&1).map(String::as_str),
            Some("val-2")
        );
    }

    #[test]
    fn validates_url_and_header_name_drafts() {
        assert!(validate_url_draft("https://api.test/{{id}}").is_none());
        assert!(validate_url_draft("   ").is_some());
        assert!(validate_url_draft("https://api.test/has space").is_some());

        assert!(validate_header_name("Authorization").is_none());
        assert!(validate_header_name("").is_some());
        assert!(validate_header_name("Bad:Header").is_some());
        assert!(validate_header_name("#comment").is_some());
        assert!(validate_header_name("//comment").is_some());
        assert!(validate_header_name("?query").is_some());
        assert!(validate_header_name("&query").is_some());
    }

    #[test]
    fn block_filter_matches_name_id_method_and_url_case_insensitively() {
        let doc = parser::parse_document(
            "### Get Profile\n# @name fetchProfile\nPOST https://api.test/v2/users\n",
        );
        let block = &doc.blocks[0];
        assert!(block_matches_filter(block, ""));
        assert!(block_matches_filter(block, "profile"));
        assert!(block_matches_filter(block, "FETCHPROFILE"));
        assert!(block_matches_filter(block, "post"));
        assert!(block_matches_filter(block, "/v2/USERS"));
        assert!(!block_matches_filter(block, "delete"));
    }
}
