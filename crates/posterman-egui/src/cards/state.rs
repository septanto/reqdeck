use super::structured::BlockEditDraft;
use std::{
    collections::{BTreeSet, HashMap},
    sync::atomic::{AtomicU64, Ordering},
};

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
    pub(super) block_ids: Vec<BlockId>,
    pub(super) expanded_blocks: BTreeSet<BlockId>,
    pub(super) body_shown_blocks: BTreeSet<BlockId>,
    pub(super) active_block: Option<BlockId>,
    pub filter: String,
    /// Stay in raw editor fallback while the user is actively typing in a
    /// newly opened empty/preamble-only file so typing `### Name` never loses focus.
    pub raw_fallback: bool,
    pub(super) drafts: HashMap<BlockId, BlockEditDraft>,
    /// Last `EditorBuffer::revision()` observed/produced by Cards view; if the buffer revision
    /// changes externally (e.g. Raw mode edit or reload), stale `drafts` are cleared.
    pub(super) last_cards_rev: Option<u64>,
    /// Cached `(buffer_revision, byte_offset, char_offset)` to avoid O(file_len)
    /// `chars().count()` scans on every frame while a card field is focused.
    cached_char_offset: Option<(u64, usize, usize)>,
    /// Cached matching block indices keyed by `(buffer_revision, filter_text)`.
    pub(super) cached_matching: Option<(u64, String, Vec<usize>)>,
    /// Measured collapsed card heights (including trailing gap) for off-screen culling in large files.
    pub(super) card_heights: HashMap<BlockId, f32>,
    pub(super) collapsed_card_height: f32,
    /// Measured expanded card heights (including trailing gap) for off-screen culling in large files.
    pub(super) expanded_card_heights: HashMap<BlockId, f32>,
    pub(super) expanded_card_height: f32,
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
        self.expanded_card_heights.remove(&id);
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

    /// Mark `block_id` as active and synchronize `cursor_index` to `block_byte_start`
    /// so the response panel and Raw view stay in sync with the active card.
    pub(super) fn activate_block(
        &mut self,
        cursor_index: &mut usize,
        buffer_rev: u64,
        source: &str,
        block_id: BlockId,
        block_byte_start: usize,
    ) {
        self.set_active_id(Some(block_id));
        *cursor_index = self.char_offset_for(buffer_rev, source, block_byte_start);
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

    /// Prepend `delta` newly created blocks before index 0 (e.g. typing `###` in the preamble)
    /// so all existing blocks keep their stable [`BlockId`]s, drafts, expansion, and heights.
    pub(super) fn on_blocks_prepended(&mut self, delta: usize) {
        if delta == 0 {
            return;
        }
        let mut new_ids = Vec::with_capacity(delta);
        for _ in 0..delta {
            let id = BlockId::next();
            self.expanded_blocks.insert(id);
            new_ids.push(id);
        }
        self.block_ids.splice(0..0, new_ids);
    }

    /// Remove the block at `index` and prune its associated per-card UI state.
    #[cfg(test)]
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
    #[cfg(test)]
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
