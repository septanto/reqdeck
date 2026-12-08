mod header;
mod preamble;
mod structured;

use crate::{
    editor::{self, HighlightCache},
    icons,
    theme::{self, Palette},
};
use eframe::egui;
use posterman_core::{
    editor::EditorBuffer,
    env::Variables,
    highlight::ResponseHighlightContext,
    json_tree::contains_ascii_case_insensitive,
    parser::{self, Document, RequestBlock},
};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use header::CardHeaderParams;
use preamble::PreambleParams;
use structured::{BlockEditDraft, MalformedCardParams, StructuredCardParams};

/// Stable runtime identity for a request block within a file, decoupled from its
/// positional index so insertions, splits, deletions, and reorders preserve per-card
/// expansion, drafts, heights, and widget IDs cleanly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockId(u64);

impl BlockId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditorViewMode {
    #[default]
    Cards,
    Raw,
}

#[derive(Default)]
pub struct FileCardState {
    pub initialized: bool,
    pub preamble_expanded: bool,
    block_ids: Vec<BlockId>,
    expanded_blocks: BTreeSet<BlockId>,
    body_shown_blocks: BTreeSet<BlockId>,
    active_block: Option<BlockId>,
    pub filter: String,
    /// Stay in raw editor fallback while the user is actively typing in a
    /// newly opened empty/preamble-only file so typing `### Name` never loses focus.
    pub raw_fallback: bool,
    drafts: HashMap<BlockId, BlockEditDraft>,
    /// Cached `(buffer_revision, byte_offset, char_offset)` to avoid O(file_len)
    /// `chars().count()` scans on every frame while a card field is focused.
    cached_char_offset: Option<(u64, usize, usize)>,
    /// Cached matching block indices keyed by `(buffer_revision, filter_text)`.
    cached_matching: Option<(u64, String, Vec<usize>)>,
    /// Measured card heights (including trailing gap) for off-screen culling in large files.
    card_heights: HashMap<BlockId, f32>,
    collapsed_card_height: f32,
}

impl FileCardState {
    pub(super) fn sync_block_count(&mut self, count: usize) {
        while self.block_ids.len() < count {
            self.block_ids.push(BlockId::next());
        }
        if self.block_ids.len() > count {
            let removed: Vec<BlockId> = self.block_ids.drain(count..).collect();
            for id in removed {
                self.prune_id(id);
            }
        }
        if let Some(active) = self.active_block
            && !self.block_ids.contains(&active)
        {
            self.active_block = self.block_ids.last().copied();
        }
        if self.active_block.is_none() && !self.block_ids.is_empty() {
            self.active_block = Some(self.block_ids[0]);
        }
    }

    fn prune_id(&mut self, id: BlockId) {
        self.expanded_blocks.remove(&id);
        self.body_shown_blocks.remove(&id);
        self.drafts.remove(&id);
        self.card_heights.remove(&id);
        if self.active_block == Some(id) {
            self.active_block = None;
        }
    }

    pub(super) fn ensure_id(&mut self, index: usize) -> BlockId {
        if index >= self.block_ids.len() {
            self.sync_block_count(index + 1);
        }
        self.block_ids[index]
    }

    pub fn block_id(&self, index: usize) -> Option<BlockId> {
        self.block_ids.get(index).copied()
    }

    pub fn index_of(&self, id: BlockId) -> Option<usize> {
        self.block_ids.iter().position(|&existing| existing == id)
    }

    pub fn is_block_expanded(&self, index: usize) -> bool {
        self.block_id(index)
            .is_some_and(|id| self.expanded_blocks.contains(&id))
    }

    pub(super) fn is_id_expanded(&self, id: BlockId) -> bool {
        self.expanded_blocks.contains(&id)
    }

    pub(super) fn set_id_expanded(&mut self, id: BlockId, expanded: bool) {
        if expanded {
            self.expanded_blocks.insert(id);
        } else {
            self.expanded_blocks.remove(&id);
        }
    }

    pub(super) fn set_block_expanded(&mut self, index: usize, expanded: bool) {
        let id = self.ensure_id(index);
        self.set_id_expanded(id, expanded);
    }

    pub(super) fn is_id_body_shown(&self, id: BlockId) -> bool {
        self.body_shown_blocks.contains(&id)
    }

    pub(super) fn set_id_body_shown(&mut self, id: BlockId) {
        self.body_shown_blocks.insert(id);
    }

    pub fn active_block_index(&self) -> Option<usize> {
        self.active_block.and_then(|id| self.index_of(id))
    }

    pub(super) fn set_active_block(&mut self, index: Option<usize>) {
        self.active_block = index.map(|idx| self.ensure_id(idx));
    }

    pub(super) fn set_active_id(&mut self, id: Option<BlockId>) {
        self.active_block = id;
    }

    /// Splice `delta` newly split/inserted blocks right after `after_index`.
    /// Existing blocks after `after_index` retain their stable [`BlockId`]s (keeping
    /// their expanded state, body visibility, heights, and drafts intact).
    pub(super) fn on_blocks_inserted(&mut self, after_index: usize, delta: usize) {
        if delta == 0 {
            return;
        }
        let insert_at = (after_index + 1).min(self.block_ids.len());
        let mut new_ids = Vec::with_capacity(delta);
        for _ in 0..delta {
            let id = BlockId::next();
            self.expanded_blocks.insert(id);
            new_ids.push(id);
        }
        self.block_ids.splice(insert_at..insert_at, new_ids);
        // Clear drafts on the split block itself since its body was replaced.
        if let Some(split_id) = self.block_id(after_index) {
            self.drafts.remove(&split_id);
        }
    }

    /// Remove the block at `index` and prune its associated per-card UI state.
    #[allow(dead_code)]
    pub(super) fn on_block_removed(&mut self, index: usize) {
        if index < self.block_ids.len() {
            let removed = self.block_ids.remove(index);
            self.prune_id(removed);
            if self.active_block.is_none() && !self.block_ids.is_empty() {
                let next_idx = index.min(self.block_ids.len() - 1);
                self.active_block = Some(self.block_ids[next_idx]);
            }
        }
    }

    /// Reorder a block from `from` to `to`, keeping all per-card state attached to its [`BlockId`].
    #[allow(dead_code)]
    pub(super) fn on_block_moved(&mut self, from: usize, to: usize) {
        if from < self.block_ids.len() && to < self.block_ids.len() && from != to {
            let id = self.block_ids.remove(from);
            self.block_ids.insert(to, id);
        }
    }

    pub(super) fn char_offset_for(
        &mut self,
        buffer_rev: u64,
        source: &str,
        byte_offset: usize,
    ) -> usize {
        if let Some((rev, cached_byte, cached_char)) = self.cached_char_offset
            && rev == buffer_rev
            && cached_byte == byte_offset
        {
            return cached_char;
        }
        let char_offset = source[..byte_offset].chars().count();
        self.cached_char_offset = Some((buffer_rev, byte_offset, char_offset));
        char_offset
    }
}

pub(super) struct RenameState {
    pub path: PathBuf,
    pub block_id: BlockId,
    pub draft: String,
    pub initial: String,
    pub needs_focus: bool,
}

#[derive(Default)]
pub struct CardViewState {
    pub mode: EditorViewMode,
    per_file: HashMap<PathBuf, FileCardState>,
    caches: HashMap<egui::Id, (u64, HighlightCache)>,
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
}

#[derive(Default)]
pub struct CardShowOutput {
    pub action: Option<CardAction>,
    pub blocks_inserted: Option<(usize, usize)>,
    pub renamed_block: Option<usize>,
}

pub struct CardShowContext<'a> {
    pub root: Option<&'a Path>,
    pub buffer: &'a mut EditorBuffer,
    pub doc: &'a Document,
    pub raw_cache: &'a mut HighlightCache,
    pub known: Option<&'a BTreeSet<String>>,
    pub known_rev: u64,
    pub variables: Option<&'a Variables>,
    pub cached_responses: &'a BTreeSet<(PathBuf, String)>,
    pub responses_rev: u64,
    pub cursor_index: &'a mut usize,
    pub focus_editor: &'a mut bool,
    pub any_sending: bool,
    pub sending_block: Option<usize>,
    pub pinned_blocks: &'a BTreeSet<usize>,
}

pub(super) enum PendingEdit {
    Preamble {
        new_preamble: String,
    },
    BlockRaw {
        index: usize,
        new_body: String,
    },
    SetMethod {
        index: usize,
        method: String,
    },
    SetUrl {
        index: usize,
        url: String,
    },
    SetHeader {
        index: usize,
        header_index: usize,
        name: String,
        value: String,
    },
    AddHeader {
        index: usize,
        name: String,
        value: String,
    },
    RemoveHeader {
        index: usize,
        header_index: usize,
    },
    SetBody {
        index: usize,
        new_body: String,
    },
    Append,
}

impl CardViewState {
    pub fn clear(&mut self) {
        self.per_file.clear();
        self.caches.clear();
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

    pub fn on_file_renamed(&mut self, old: &Path, new: &Path) {
        if let Some(state) = self.per_file.remove(old) {
            self.per_file.insert(new.to_path_buf(), state);
        }
        if self.renaming.as_ref().is_some_and(|r| r.path == old) {
            self.renaming = None;
        }
        if self
            .cached_file
            .as_ref()
            .is_some_and(|(_, path)| path == old)
        {
            self.caches.clear();
            self.cached_file = None;
        }
    }

    pub fn on_dir_renamed(&mut self, old: &Path, new: &Path) {
        let mut migrated = Vec::new();
        self.per_file.retain(|key, value| {
            if let Ok(rest) = key.strip_prefix(old) {
                migrated.push((new.join(rest), std::mem::take(value)));
                false
            } else {
                true
            }
        });
        for (key, value) in migrated {
            self.per_file.insert(key, value);
        }
        if self
            .renaming
            .as_ref()
            .is_some_and(|r| r.path.starts_with(old))
        {
            self.renaming = None;
        }
        if self
            .cached_file
            .as_ref()
            .is_some_and(|(_, path)| path.starts_with(old))
        {
            self.caches.clear();
            self.cached_file = None;
        }
    }

    pub fn on_file_deleted(&mut self, path: &Path) {
        self.per_file.remove(path);
        if self.renaming.as_ref().is_some_and(|r| r.path == path) {
            self.renaming = None;
        }
        if self
            .cached_file
            .as_ref()
            .is_some_and(|(_, cached)| cached == path)
        {
            self.caches.clear();
            self.cached_file = None;
        }
    }

    pub fn on_dir_deleted(&mut self, path: &Path) {
        self.per_file.retain(|key, _| !key.starts_with(path));
        if self
            .renaming
            .as_ref()
            .is_some_and(|r| r.path.starts_with(path))
        {
            self.renaming = None;
        }
        if self
            .cached_file
            .as_ref()
            .is_some_and(|(_, cached)| cached.starts_with(path))
        {
            self.caches.clear();
            self.cached_file = None;
        }
    }

    /// Commit any active inline title rename for `path` into `text`, returning the renamed block
    /// index if `text` changed.
    pub fn commit_active_rename(&mut self, path: &Path, text: &mut String) -> Option<usize> {
        let state = self.renaming.take()?;
        if state.path != path || state.draft == state.initial {
            return None;
        }
        let block_index = self.per_file.get(path)?.index_of(state.block_id)?;
        let doc = parser::parse_document(text);
        let block = doc.blocks.get(block_index)?;
        parser::rename_block(text, block, &state.draft).then_some(block_index)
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

    /// Summary string for the editor header right-hand side in Cards mode.
    /// Returns `None` when the raw fallback editor is active (caller shows `line N`).
    pub fn header_summary(&self, path: &Path, doc: &Document) -> Option<String> {
        if doc.blocks.is_empty() || self.is_raw_fallback(path) {
            return None;
        }
        let total = doc.blocks.len();
        let filter = self
            .per_file
            .get(path)
            .map(|state| state.filter.as_str())
            .unwrap_or("");
        if filter.trim().is_empty() {
            let noun = if total == 1 { "request" } else { "requests" };
            Some(format!("{total} {noun}"))
        } else {
            let shown = doc
                .blocks
                .iter()
                .filter(|block| block_matches_filter(block, filter))
                .count();
            Some(format!("{shown} / {total} shown"))
        }
    }

    fn ensure_cache_file(&mut self, root: Option<&Path>, path: &Path) {
        let key = (root.map(Path::to_path_buf), path.to_path_buf());
        if self.cached_file.as_ref() != Some(&key) {
            self.caches.clear();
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
            raw_cache,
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
        } = ctx;

        self.ensure_cache_file(root, &buffer.path);
        let buffer_rev = buffer.revision();

        let raw_id = egui::Id::new((root, &buffer.path));
        let raw_has_focus = ui.ctx().memory(|memory| memory.has_focus(raw_id));

        let file_state = self.per_file.entry(buffer.path.clone()).or_default();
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
        } else if file_state.raw_fallback && !raw_has_focus && !*focus_editor {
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

        if file_state.raw_fallback {
            self.renaming = None;
            let mut append_clicked = false;
            ui.horizontal(|ui| {
                if doc.blocks.is_empty() {
                    ui.label(
                        egui::RichText::new("Type a request below, or click + to add a card.")
                            .small()
                            .color(p.weak),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::accent_icon_button(ui, icons::PLUS, "+ Request", true, &p)
                        .on_hover_text("Append a new request block")
                        .clicked()
                    {
                        append_clicked = true;
                    }
                });
            });
            ui.add_space(2.0);
            egui::ScrollArea::both()
                .id_salt((root, &buffer.path))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let output = editor::show(
                        ui,
                        buffer,
                        raw_cache,
                        raw_id,
                        known,
                        Some(known_rev),
                        Some(cached_responses),
                        Some(responses_rev),
                    );
                    if let Some(range) = output.cursor_range {
                        *cursor_index = range.primary.index.0;
                    }
                    if *focus_editor {
                        output.response.request_focus();
                        *focus_editor = false;
                    }
                });
            if append_clicked {
                let new_idx = parser::append_request(&mut buffer.text, "New request");
                buffer.mark_modified();
                file_state.filter.clear();
                file_state.raw_fallback = false;
                let new_id = file_state.ensure_id(new_idx);
                file_state.set_id_expanded(new_id, true);
                file_state.set_active_id(Some(new_id));
                self.pending_focus_block = Some(new_id);
                ui.ctx().request_repaint();
            }
            return CardShowOutput::default();
        }

        let needs_matching_rebuild = file_state
            .cached_matching
            .as_ref()
            .is_none_or(|(rev, filter, _)| *rev != buffer_rev || filter != &file_state.filter);
        if needs_matching_rebuild {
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
        let matching: Vec<usize> = file_state
            .cached_matching
            .as_ref()
            .map(|(_, _, list)| list.clone())
            .unwrap_or_default();

        if self.renaming.as_ref().is_some_and(|r| {
            r.path != buffer.path
                || file_state
                    .index_of(r.block_id)
                    .is_none_or(|idx| idx >= doc.blocks.len() || !matching.contains(&idx))
        }) {
            self.renaming = None;
        }

        let mut pending_edits: Vec<PendingEdit> = Vec::new();
        let mut action: Option<CardAction> = None;
        let mut start_rename: Option<(usize, BlockId)> = None;
        let mut commit_rename = false;
        let mut cancel_rename = false;

        // Card action bar: inline filter + compact Lucide icon actions.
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

        show_cards_toolbar(
            ui,
            root,
            &buffer.path,
            doc.preamble.is_some(),
            &matching,
            can_expand,
            can_collapse,
            file_state,
            &mut pending_edits,
            &p,
        );
        ui.add_space(4.0);

        let response_highlight = ResponseHighlightContext {
            current_file: &buffer.path,
            cached_responses,
        };

        let show_preamble = doc.preamble.as_ref().is_some_and(|preamble| {
            let query = file_state.filter.trim();
            if query.is_empty() {
                return true;
            }
            preamble
                .variable_names
                .iter()
                .any(|name| contains_ascii_case_insensitive(name, query))
        });

        let pending_focus_block = &mut self.pending_focus_block;
        let pending_scroll_block = &mut self.pending_scroll_block;
        let caches = &mut self.caches;
        let renaming = &mut self.renaming;
        let last_title_click = &mut self.last_title_click;
        let now = ui.input(|i| i.time);

        egui::ScrollArea::vertical()
            .id_salt(("cards_vscroll", root, &buffer.path))
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                let scroll_origin_y = ui.cursor().top();
                if show_preamble && let Some(preamble_doc) = &doc.preamble {
                    preamble::show_preamble_card(
                        ui,
                        &p,
                        PreambleParams {
                            root,
                            buffer_path: &buffer.path,
                            source: &buffer.text,
                            preamble: preamble_doc,
                            known,
                            known_rev,
                            variables,
                            response_highlight,
                            responses_rev,
                            current_frame,
                            file_state,
                            caches,
                            cursor_index,
                            pending_edits: &mut pending_edits,
                        },
                    );
                }

                if matching.is_empty() {
                    if theme::empty_state(
                        ui,
                        Some(icons::SEARCH),
                        "No matching requests",
                        Some("Try a different name, method, or URL."),
                        Some("Clear filter"),
                        &p,
                    ) {
                        file_state.filter.clear();
                    }
                } else {
                    let send_btn_size = theme::labeled_icon_button_size(ui, icons::SEND, "Send");
                    let enable_culling = matching.len() > 20;
                    let default_collapsed_h = if file_state.collapsed_card_height > 0.0 {
                        file_state.collapsed_card_height
                    } else {
                        44.0
                    };
                    let overscan = 250.0_f32;
                    for &index in &matching {
                        let block = &doc.blocks[index];
                        let block_id = file_state.ensure_id(index);
                        let is_expanded = file_state.is_id_expanded(block_id);
                        let is_active = file_state.active_block == Some(block_id);
                        let is_sending = sending_block == Some(index);
                        let is_pinned = pinned_blocks.contains(&index);
                        let is_renaming = renaming.as_ref().is_some_and(|r| r.block_id == block_id);

                        if enable_culling
                            && !is_expanded
                            && !is_renaming
                            && *pending_scroll_block != Some(block_id)
                            && *pending_focus_block != Some(block_id)
                            && !(*focus_editor && is_active)
                        {
                            let est_h = file_state
                                .card_heights
                                .get(&block_id)
                                .copied()
                                .unwrap_or(default_collapsed_h);
                            let rel_y = ui.cursor().top() - scroll_origin_y;
                            if rel_y + est_h < viewport.min.y - overscan
                                || rel_y > viewport.max.y + overscan
                            {
                                ui.allocate_space(egui::vec2(ui.available_width().max(1.0), est_h));
                                continue;
                            }
                        }

                        let bg_idx = ui.painter().add(egui::Shape::Noop);
                        let card_scope = ui.scope_builder(
                            egui::UiBuilder::new()
                                .id_salt(("card_box", root, &buffer.path, block_id))
                                .sense(egui::Sense::hover()),
                            |ui| {
                                theme::card_container_frame().show(ui, |ui| {
                                    let hdr = header::show_card_header(
                                        ui,
                                        &p,
                                        CardHeaderParams {
                                            root,
                                            buffer_path: &buffer.path,
                                            index,
                                            block_id,
                                            block,
                                            is_expanded,
                                            is_sending,
                                            any_sending,
                                            is_pinned,
                                            is_renaming,
                                            send_btn_size,
                                            cached_responses,
                                            now,
                                            renaming,
                                            last_title_click,
                                        },
                                    );
                                    if let Some(hdr_action) = hdr.action {
                                        if matches!(hdr_action, CardAction::Send(_)) {
                                            file_state.set_active_id(Some(block_id));
                                        }
                                        action = Some(hdr_action);
                                    }
                                    if hdr.start_rename {
                                        start_rename = Some((index, block_id));
                                    }
                                    if hdr.commit_rename {
                                        commit_rename = true;
                                    }
                                    if hdr.cancel_rename {
                                        cancel_rename = true;
                                    }
                                    if hdr.toggled {
                                        file_state.set_active_id(Some(block_id));
                                        file_state.set_id_expanded(block_id, !is_expanded);
                                    }

                                    if is_expanded {
                                        ui.add_space(3.0);
                                        theme::hairline(ui, &p);
                                        ui.add_space(4.0);
                                        match &block.request {
                                            Ok(req) => structured::show_structured_card_body(
                                                ui,
                                                &p,
                                                StructuredCardParams {
                                                    root,
                                                    buffer_path: &buffer.path,
                                                    buffer_rev,
                                                    source: &buffer.text,
                                                    index,
                                                    block_id,
                                                    block,
                                                    req,
                                                    is_active,
                                                    known,
                                                    known_rev,
                                                    variables,
                                                    response_highlight,
                                                    responses_rev,
                                                    current_frame,
                                                    file_state,
                                                    caches,
                                                    cursor_index,
                                                    pending_focus_block,
                                                    focus_editor,
                                                    pending_edits: &mut pending_edits,
                                                },
                                            ),
                                            Err(err) => structured::show_malformed_card_body(
                                                ui,
                                                &p,
                                                MalformedCardParams {
                                                    root,
                                                    buffer_path: &buffer.path,
                                                    buffer_rev,
                                                    source: &buffer.text,
                                                    index,
                                                    block_id,
                                                    block,
                                                    err,
                                                    is_active,
                                                    known,
                                                    known_rev,
                                                    variables,
                                                    response_highlight,
                                                    responses_rev,
                                                    current_frame,
                                                    file_state,
                                                    caches,
                                                    cursor_index,
                                                    pending_focus_block,
                                                    focus_editor,
                                                    pending_edits: &mut pending_edits,
                                                },
                                            ),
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
                            &p,
                        );
                        let measured_h = card_resp.rect.height() + 5.0;
                        if !is_expanded {
                            file_state.card_heights.insert(block_id, measured_h);
                            file_state.collapsed_card_height = measured_h;
                        }
                        if *pending_scroll_block == Some(block_id) {
                            card_resp.scroll_to_me(Some(egui::Align::Center));
                            *pending_scroll_block = None;
                        }
                        ui.add_space(5.0);
                    }
                }
            });

        // Evict stale highlight caches for collapsed cards / removed headers.
        self.caches
            .retain(|_, (last_frame, _)| current_frame.saturating_sub(*last_frame) <= 2);

        // Clear any unconsumed focus request (e.g. when a multi-request file opens collapsed).
        *focus_editor = false;

        let mut committed_rename = None;
        if cancel_rename {
            self.renaming = None;
            ui.ctx().request_repaint();
        } else if commit_rename && let Some(state) = self.renaming.take() {
            if state.draft != state.initial
                && let Some(idx) = file_state.index_of(state.block_id)
            {
                committed_rename = Some((idx, state.draft));
            }
            ui.ctx().request_repaint();
        }

        // Apply any slice edits, renames, or appends AFTER rendering all cards so byte ranges in
        // `doc` stay valid throughout the frame.
        let (buffer_mutated, blocks_inserted, renamed_block) = apply_pending_edits(
            buffer,
            doc,
            file_state,
            pending_edits,
            committed_rename,
            &mut self.renaming,
            &mut self.pending_focus_block,
        );

        if buffer_mutated {
            buffer.mark_modified();
        }
        if let Some((index, block_id)) = start_rename {
            let initial = if buffer_mutated {
                let fresh = parser::parse_document(&buffer.text);
                fresh
                    .blocks
                    .get(index)
                    .and_then(|block| parser::explicit_block_title(&buffer.text, block))
                    .unwrap_or("")
                    .to_owned()
            } else {
                doc.blocks
                    .get(index)
                    .and_then(|block| parser::explicit_block_title(&buffer.text, block))
                    .unwrap_or("")
                    .to_owned()
            };
            file_state.set_active_id(Some(block_id));
            self.renaming = Some(RenameState {
                path: buffer.path.clone(),
                block_id,
                draft: initial.clone(),
                initial,
                needs_focus: true,
            });
            ui.ctx().request_repaint();
        } else if buffer_mutated {
            ui.ctx().request_repaint();
        }

        CardShowOutput {
            action,
            blocks_inserted,
            renamed_block,
        }
    }
}

fn apply_pending_edits(
    buffer: &mut EditorBuffer,
    doc: &Document,
    file_state: &mut FileCardState,
    pending_edits: Vec<PendingEdit>,
    mut committed_rename: Option<(usize, String)>,
    renaming: &mut Option<RenameState>,
    pending_focus_block: &mut Option<BlockId>,
) -> (bool, Option<(usize, usize)>, Option<usize>) {
    let mut blocks_inserted = None;
    let mut renamed_block = None;
    let mut buffer_mutated = false;
    let mut current_doc: Option<Document> = None;
    let mut edits_iter = pending_edits.into_iter().peekable();

    while let Some(edit) = edits_iter.next() {
        let active_doc = current_doc.as_ref().unwrap_or(doc);
        let mut mutated = false;
        match edit {
            PendingEdit::Preamble { new_preamble } => {
                if let Some(preamble) = &active_doc.preamble {
                    parser::replace_preamble(&mut buffer.text, preamble, &new_preamble);
                    mutated = true;
                }
            }
            PendingEdit::BlockRaw { index, new_body } => {
                if let Some(block) = active_doc.blocks.get(index) {
                    let old_count = active_doc.blocks.len();
                    parser::replace_block_body(&mut buffer.text, block, &new_body);
                    let parsed = parser::parse_document(&buffer.text);
                    if parsed.blocks.len() > old_count {
                        let delta = parsed.blocks.len() - old_count;
                        file_state.on_blocks_inserted(index, delta);
                        blocks_inserted = Some((index, delta));
                        *renaming = None;
                    }
                    current_doc = Some(parsed);
                    buffer_mutated = true;
                    continue;
                }
            }
            PendingEdit::SetMethod { index, method } => {
                if let Some(block) = active_doc.blocks.get(index)
                    && parser::set_request_method(&mut buffer.text, block, &method)
                {
                    mutated = true;
                }
            }
            PendingEdit::SetUrl { index, url } => {
                if let Some(block) = active_doc.blocks.get(index)
                    && parser::set_request_url(&mut buffer.text, block, &url)
                {
                    mutated = true;
                }
            }
            PendingEdit::SetHeader {
                index,
                header_index,
                name,
                value,
            } => {
                if let Some(block) = active_doc.blocks.get(index)
                    && parser::set_request_header(
                        &mut buffer.text,
                        block,
                        header_index,
                        &name,
                        &value,
                    )
                {
                    mutated = true;
                }
            }
            PendingEdit::AddHeader { index, name, value } => {
                if let Some(block) = active_doc.blocks.get(index)
                    && parser::add_request_header(&mut buffer.text, block, &name, &value)
                {
                    mutated = true;
                }
            }
            PendingEdit::RemoveHeader {
                index,
                header_index,
            } => {
                if let Some(block) = active_doc.blocks.get(index)
                    && parser::remove_request_header(&mut buffer.text, block, header_index)
                {
                    mutated = true;
                }
            }
            PendingEdit::SetBody { index, new_body } => {
                if let Some(block) = active_doc.blocks.get(index) {
                    let old_count = active_doc.blocks.len();
                    if parser::set_request_body(&mut buffer.text, block, &new_body) {
                        let parsed = parser::parse_document(&buffer.text);
                        if parsed.blocks.len() > old_count {
                            let delta = parsed.blocks.len() - old_count;
                            file_state.on_blocks_inserted(index, delta);
                            blocks_inserted = Some((index, delta));
                            *renaming = None;
                        }
                        current_doc = Some(parsed);
                        buffer_mutated = true;
                        continue;
                    }
                }
            }
            PendingEdit::Append => {
                if let Some((index, new_name)) = committed_rename.take()
                    && let Some(block) = active_doc.blocks.get(index)
                    && parser::rename_block(&mut buffer.text, block, &new_name)
                {
                    renamed_block = Some(index);
                }
                let new_idx = parser::append_request(&mut buffer.text, "New request");
                file_state.filter.clear();
                file_state.raw_fallback = false;
                let new_id = file_state.ensure_id(new_idx);
                file_state.set_id_expanded(new_id, true);
                file_state.set_active_id(Some(new_id));
                *pending_focus_block = Some(new_id);
                mutated = true;
            }
        }
        if mutated {
            buffer_mutated = true;
            if edits_iter.peek().is_some() {
                current_doc = Some(parser::parse_document(&buffer.text));
            }
        }
    }

    if let Some((index, new_name)) = committed_rename {
        let changed = if buffer_mutated {
            let fresh = parser::parse_document(&buffer.text);
            fresh
                .blocks
                .get(index)
                .is_some_and(|block| parser::rename_block(&mut buffer.text, block, &new_name))
        } else {
            doc.blocks
                .get(index)
                .is_some_and(|block| parser::rename_block(&mut buffer.text, block, &new_name))
        };
        if changed {
            renamed_block = Some(index);
            buffer_mutated = true;
        }
    }

    (buffer_mutated, blocks_inserted, renamed_block)
}

#[allow(clippy::too_many_arguments)]
fn show_cards_toolbar(
    ui: &mut egui::Ui,
    root: Option<&Path>,
    buffer_path: &Path,
    has_preamble: bool,
    matching: &[usize],
    can_expand: bool,
    can_collapse: bool,
    file_state: &mut FileCardState,
    pending_edits: &mut Vec<PendingEdit>,
    p: &Palette,
) {
    ui.horizontal(|ui| {
        let filter_id = egui::Id::new(("card_filter", root, buffer_path));
        let filter_focused = ui.ctx().memory(|mem| mem.has_focus(filter_id));
        let icons_reserve = 92.0;
        let bar_width = (ui.available_width() - icons_reserve).clamp(110.0, 340.0);
        theme::inline_input_frame(p, filter_focused).show(ui, |ui| {
            ui.set_width((bar_width - 16.0).max(94.0));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.label(
                    icons::rich(ui.ctx(), icons::SEARCH)
                        .size(12.5)
                        .color(if filter_focused { p.accent } else { p.weak }),
                );
                let has_query = !file_state.filter.is_empty();
                let clear_reserve = if has_query { 22.0 } else { 0.0 };
                let edit_w = (ui.available_width() - clear_reserve).max(40.0);
                let output = egui::TextEdit::singleline(&mut file_state.filter)
                    .id(filter_id)
                    .frame(egui::Frame::NONE)
                    .hint_text(egui::RichText::new("Filter requests…").color(p.weak))
                    .desired_width(edit_w)
                    .show(ui);
                if (output.response.has_focus() || output.response.lost_focus())
                    && !file_state.filter.is_empty()
                    && ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                {
                    file_state.filter.clear();
                }
                if has_query {
                    let clear_resp = ui.add(
                        egui::Button::new(icons::rich(ui.ctx(), icons::X).size(12.0).color(p.weak))
                            .frame(false)
                            .min_size(egui::Vec2::splat(16.0)),
                    );
                    clear_resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), "×")
                    });
                    if clear_resp.on_hover_text("Clear filter").clicked() {
                        file_state.filter.clear();
                    }
                }
            });
        });

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;

            if theme::accent_icon_button(ui, icons::PLUS, "+ Request", true, p)
                .on_hover_text("Append a new request block")
                .clicked()
            {
                pending_edits.push(PendingEdit::Append);
            }

            theme::vertical_hairline(ui, 14.0, p);

            if theme::icon_button(
                ui,
                icons::CHEVRONS_DOWN_UP,
                "Collapse all",
                false,
                can_collapse,
                p,
            )
            .on_hover_text("Collapse all shown request cards")
            .clicked()
            {
                for &index in matching {
                    file_state.set_block_expanded(index, false);
                }
                file_state.preamble_expanded = false;
            }

            if theme::icon_button(
                ui,
                icons::CHEVRONS_UP_DOWN,
                "Expand all",
                false,
                can_expand,
                p,
            )
            .on_hover_text("Expand all shown request cards")
            .clicked()
            {
                for &index in matching {
                    file_state.set_block_expanded(index, true);
                }
                if file_state.filter.trim().is_empty() && has_preamble {
                    file_state.preamble_expanded = true;
                }
            }
        });
    });
}

pub fn block_matches_filter(block: &RequestBlock, filter: &str) -> bool {
    let query = filter.trim();
    if query.is_empty() {
        return true;
    }
    if contains_ascii_case_insensitive(&block.name, query) {
        return true;
    }
    if block
        .request_id
        .as_deref()
        .is_some_and(|id| contains_ascii_case_insensitive(id, query))
    {
        return true;
    }
    if let Ok(req) = &block.request
        && (contains_ascii_case_insensitive(&req.method, query)
            || contains_ascii_case_insensitive(&req.url, query))
    {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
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

        // Reordering moves id2 to index 0 with all state intact.
        state.on_block_moved(4, 0);
        assert_eq!(state.block_id(0), Some(id2));
        assert!(state.is_block_expanded(0));
        assert_eq!(state.active_block_index(), Some(0));

        // Removing index 0 prunes id2 and picks a valid fallback active block.
        state.on_block_removed(0);
        assert!(state.index_of(id2).is_none());
        assert!(!state.drafts.contains_key(&id2));
        assert_eq!(state.active_block_index(), Some(0));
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
