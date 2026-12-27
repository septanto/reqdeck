use super::StateStore;
use crate::{
    fs_safe::PathMutation,
    parser::{Document, RequestBlock, UNNAMED_REQUEST},
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedRequest {
    pub path: PathBuf,
    pub block_index: usize,
    pub name: String,
    pub method: Option<String>,
    pub url: Option<String>,
}

impl PinnedRequest {
    pub fn from_block(path: PathBuf, block_index: usize, block: &RequestBlock) -> Self {
        let (method, url) = block_signature(block);
        Self {
            path,
            block_index,
            name: block.name.clone(),
            method: method.map(str::to_owned),
            url: url.map(str::to_owned),
        }
    }

    /// Whether `block` matches this pinned request on `(name, method, url)`.
    fn matches_block_exact(&self, block: &RequestBlock) -> bool {
        if block.name != self.name {
            return false;
        }
        let (method, url) = block_signature(block);
        method == self.method.as_deref() && url == self.url.as_deref()
    }

    /// Whether `block` matches this pinned request by a non-generic `###` name alone
    /// (used only after exact matches have been claimed, so editing a named request's URL
    /// in place keeps tracking it without hijacking shifted duplicate-named blocks).
    fn matches_named_in_place(&self, block: &RequestBlock) -> bool {
        self.name != UNNAMED_REQUEST && block.name == self.name
    }

    fn update_from_block(&mut self, block_index: usize, block: &RequestBlock) -> bool {
        let (method, url) = block_signature(block);
        let changed = self.block_index != block_index
            || self.name != block.name
            || self.method.as_deref() != method
            || self.url.as_deref() != url;
        if changed {
            self.block_index = block_index;
            self.name.clone_from(&block.name);
            self.method = method.map(str::to_owned);
            self.url = url.map(str::to_owned);
        }
        changed
    }
}

fn block_signature(block: &RequestBlock) -> (Option<&str>, Option<&str>) {
    match &block.request {
        Ok(req) => (Some(req.method.as_str()), Some(req.url.as_str())),
        Err(_) => (None, None),
    }
}

impl StateStore {
    pub fn pins(&self) -> &[PinnedRequest] {
        &self.pins
    }

    pub fn pinned_indices_for_file(&self, path: &Path) -> BTreeSet<usize> {
        self.pins
            .iter()
            .filter(|pin| pin.path == path)
            .map(|pin| pin.block_index)
            .collect()
    }

    /// Toggle pinning for `(path, block_index)`. Returns `true` if now pinned, `false` if unpinned.
    pub fn toggle(&mut self, path: &Path, block_index: usize, block: &RequestBlock) -> bool {
        if let Some(pos) = self
            .pins
            .iter()
            .position(|pin| pin.path == path && pin.block_index == block_index)
        {
            self.pins.remove(pos);
            self.pins_dirty = true;
            false
        } else {
            self.pins.push(PinnedRequest::from_block(
                path.to_path_buf(),
                block_index,
                block,
            ));
            self.pins_dirty = true;
            true
        }
    }

    pub fn unpin_at(&mut self, pin_index: usize) -> bool {
        if pin_index < self.pins.len() {
            self.pins.remove(pin_index);
            self.pins_dirty = true;
            true
        } else {
            false
        }
    }

    pub fn move_up(&mut self, pin_index: usize) -> bool {
        if pin_index > 0 && pin_index < self.pins.len() {
            self.pins.swap(pin_index - 1, pin_index);
            self.pins_dirty = true;
            true
        } else {
            false
        }
    }

    pub fn move_down(&mut self, pin_index: usize) -> bool {
        if let Some(next) = pin_index.checked_add(1)
            && next < self.pins.len()
        {
            self.pins.swap(pin_index, next);
            self.pins_dirty = true;
            true
        } else {
            false
        }
    }

    /// Reconcile pins belonging to `path` against a freshly parsed `Document`.
    /// Does not delete unmatched pins so mid-edit buffer changes never wipe bookmarks.
    pub fn reconcile_file(&mut self, path: &Path, doc: &Document) -> bool {
        if doc.blocks.is_empty() || !self.pins.iter().any(|pin| pin.path == path) {
            return false;
        }

        let mut changed = false;
        let mut claimed = BTreeSet::new();
        let mut pending = Vec::new();

        // Pass 1a: keep pins whose existing index is still an exact `(name, method, url)` match.
        for (pos, pin) in self.pins.iter_mut().enumerate() {
            if pin.path != path {
                continue;
            }
            if let Some(block) = doc.blocks.get(pin.block_index)
                && !claimed.contains(&pin.block_index)
                && pin.matches_block_exact(block)
            {
                claimed.insert(pin.block_index);
                if pin.update_from_block(pin.block_index, block) {
                    changed = true;
                }
            } else {
                pending.push(pos);
            }
        }

        // Pass 1b: relocate shifted pins that have an exact `(name, method, url)` match
        // before falling back to name-only matching (prevents duplicate `###` names from
        // hijacking a neighbour when blocks shift).
        let mut after_exact = Vec::new();
        for pos in pending {
            let pin = &self.pins[pos];
            if let Some(new_idx) = find_exact_block(pin, &doc.blocks, &claimed) {
                claimed.insert(new_idx);
                if self.pins[pos].update_from_block(new_idx, &doc.blocks[new_idx]) {
                    changed = true;
                }
            } else {
                after_exact.push(pos);
            }
        }

        // Pass 1c: keep named pins whose existing index still shares the same `###` heading
        // (e.g., user edited the request's method or URL in place).
        let mut unmatched_positions = Vec::new();
        for pos in after_exact {
            let pin = &mut self.pins[pos];
            if let Some(block) = doc.blocks.get(pin.block_index)
                && !claimed.contains(&pin.block_index)
                && pin.matches_named_in_place(block)
            {
                claimed.insert(pin.block_index);
                if pin.update_from_block(pin.block_index, block) {
                    changed = true;
                }
            } else {
                unmatched_positions.push(pos);
            }
        }

        // Pass 2: relocate remaining pins via unique name or unique `(method, url)`.
        let mut still_unmatched = Vec::new();
        for pos in unmatched_positions {
            let pin = &self.pins[pos];
            let found = find_fallback_block(pin, &doc.blocks, &claimed);
            if let Some(new_idx) = found {
                claimed.insert(new_idx);
                if self.pins[pos].update_from_block(new_idx, &doc.blocks[new_idx]) {
                    changed = true;
                }
            } else {
                still_unmatched.push(pos);
            }
        }

        // Pass 3: ensure no unmatched/deleted pin squats on a live block index (0..doc.blocks.len())
        // or shares an index with another unmatched pin in the same file.
        if !still_unmatched.is_empty() {
            let mut used = claimed;
            let mut next_free = doc.blocks.len();
            for pos in still_unmatched {
                let idx = self.pins[pos].block_index;
                if idx < doc.blocks.len() || !used.insert(idx) {
                    while !used.insert(next_free) {
                        let bumped = next_free.saturating_add(1);
                        if bumped == next_free {
                            break;
                        }
                        next_free = bumped;
                    }
                    self.pins[pos].block_index = next_free;
                    next_free = next_free.saturating_add(1);
                    changed = true;
                }
            }
        }

        if changed {
            self.pins_dirty = true;
        }
        changed
    }

    /// Reconcile `path` and return the verified block index for jumping to `pin_index`,
    /// or `None` if that pinned request no longer exists in `doc`.
    pub fn resolve_for_jump(&mut self, pin_index: usize, doc: &Document) -> Option<usize> {
        let path = self.pins.get(pin_index)?.path.clone();
        self.reconcile_file(&path, doc);
        let pin = self.pins.get(pin_index)?;
        let block = doc.blocks.get(pin.block_index)?;
        if pin.matches_block_exact(block) {
            Some(pin.block_index)
        } else {
            None
        }
    }

    /// Update any pinned request at `(path, block_index)` when its `###` title is renamed inline.
    pub fn on_block_renamed(
        &mut self,
        path: &Path,
        block_index: usize,
        block: &RequestBlock,
    ) -> bool {
        let mut changed = false;
        for pin in &mut self.pins {
            if pin.path == path
                && pin.block_index == block_index
                && pin.update_from_block(block_index, block)
            {
                changed = true;
            }
        }
        if changed {
            self.pins_dirty = true;
        }
        changed
    }

    /// Shift pin indices when a card body edit splits a block into additional `###` blocks.
    pub fn on_blocks_inserted(&mut self, path: &Path, after_index: usize, delta: usize) {
        if delta == 0 {
            return;
        }
        let mut changed = false;
        for pin in &mut self.pins {
            if pin.path == path && pin.block_index > after_index {
                let next = pin.block_index.saturating_add(delta);
                if next != pin.block_index {
                    pin.block_index = next;
                    changed = true;
                }
            }
        }
        if changed {
            self.pins_dirty = true;
        }
    }

    /// Shift all pin indices for `path` forward when new `###` blocks are inserted in the preamble.
    pub fn on_blocks_prepended(&mut self, path: &Path, delta: usize) {
        if delta == 0 {
            return;
        }
        let mut changed = false;
        for pin in &mut self.pins {
            if pin.path == path {
                let next = pin.block_index.saturating_add(delta);
                if next != pin.block_index {
                    pin.block_index = next;
                    changed = true;
                }
            }
        }
        if changed {
            self.pins_dirty = true;
        }
    }

    pub fn apply_path_mutation(&mut self, mutation: PathMutation<'_>) {
        if mutation.is_noop() {
            return;
        }
        let mut changed = false;
        match mutation {
            PathMutation::FileDeleted(_) | PathMutation::DirDeleted(_) => {
                let before = self.pins.len();
                self.pins.retain(|pin| !mutation.matches_deleted(&pin.path));
                changed = self.pins.len() != before;
                if self
                    .last_request
                    .as_ref()
                    .is_some_and(|req| mutation.matches_deleted(&req.path))
                {
                    self.last_request = None;
                    self.last_request_dirty = true;
                }
            }
            PathMutation::FileRenamed { .. } | PathMutation::DirRenamed { .. } => {
                for pin in &mut self.pins {
                    if let Some(next) = mutation.rewrite(&pin.path) {
                        pin.path = next;
                        changed = true;
                    }
                }
                if let Some(req) = &mut self.last_request
                    && let Some(next) = mutation.rewrite(&req.path)
                {
                    req.path = next;
                    self.last_request_dirty = true;
                }
            }
        }
        if changed {
            self.pins_dirty = true;
        }
    }
}

fn find_exact_block(
    pin: &PinnedRequest,
    blocks: &[RequestBlock],
    claimed: &BTreeSet<usize>,
) -> Option<usize> {
    blocks.iter().enumerate().find_map(|(i, block)| {
        (!claimed.contains(&i) && pin.matches_block_exact(block)).then_some(i)
    })
}

fn find_fallback_block(
    pin: &PinnedRequest,
    blocks: &[RequestBlock],
    claimed: &BTreeSet<usize>,
) -> Option<usize> {
    // 1. Unique unclaimed name match (skip generic "Unnamed request" so unnamed blocks don't cross-match).
    if pin.name != UNNAMED_REQUEST {
        let mut name_matches = blocks.iter().enumerate().filter_map(|(i, block)| {
            (!claimed.contains(&i) && block.name == pin.name).then_some(i)
        });
        if let Some(first) = name_matches.next()
            && name_matches.next().is_none()
        {
            return Some(first);
        }
    }

    // 2. Unique unclaimed (method, url) match.
    if pin.method.is_some() {
        let mut sig_matches = blocks.iter().enumerate().filter_map(|(i, block)| {
            if claimed.contains(&i) {
                return None;
            }
            let (method, url) = block_signature(block);
            (method == pin.method.as_deref() && url == pin.url.as_deref()).then_some(i)
        });
        if let Some(first) = sig_matches.next()
            && sig_matches.next().is_none()
        {
            return Some(first);
        }
    }

    None
}
