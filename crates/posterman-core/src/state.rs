use crate::{
    fs_safe,
    parser::{Document, RequestBlock, UNNAMED_REQUEST},
};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
};

const STATE_VERSION: u64 = 1;
const MAX_STATE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitPreference {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EditorModePreference {
    #[default]
    Cards,
    Raw,
}

fn default_true() -> bool {
    true
}

fn deserialize_or_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(T::deserialize(deserializer).unwrap_or_default())
}

/// Basic user-level UI preferences persisted in `state.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiPreferences {
    #[serde(default = "default_true")]
    pub dark: bool,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub split: SplitPreference,
    #[serde(default = "default_true")]
    pub sidebar_open: bool,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub editor_mode: EditorModePreference,
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            dark: true,
            split: SplitPreference::Horizontal,
            sidebar_open: true,
            editor_mode: EditorModePreference::Cards,
        }
    }
}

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
            method,
            url,
        }
    }

    /// Whether `block` is still this pinned request without relocation. Method/URL alone is
    /// not enough: several requests may share them (e.g. GraphQL), so a shifted index would
    /// otherwise silently adopt a neighbour. Unique method/URL matches are handled by
    /// `find_matching_block` instead.
    fn matches_block(&self, block: &RequestBlock) -> bool {
        if block.name != self.name {
            return false;
        }
        if self.name != UNNAMED_REQUEST {
            return true;
        }
        let (method, url) = block_signature(block);
        method == self.method && url == self.url
    }

    fn update_from_block(&mut self, block_index: usize, block: &RequestBlock) -> bool {
        let (method, url) = block_signature(block);
        let changed = self.block_index != block_index
            || self.name != block.name
            || self.method != method
            || self.url != url;
        if changed {
            self.block_index = block_index;
            self.name.clone_from(&block.name);
            self.method = method;
            self.url = url;
        }
        changed
    }
}

fn block_signature(block: &RequestBlock) -> (Option<String>, Option<String>) {
    match &block.request {
        Ok(req) => (Some(req.method.clone()), Some(req.url.clone())),
        Err(_) => (None, None),
    }
}

/// Resolve the default OS user-local state file (`state.json`) outside any workspace.
pub fn default_storage_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        for var in ["LOCALAPPDATA", "APPDATA"] {
            if let Some(dir) = env::var_os(var)
                && !dir.is_empty()
            {
                return Some(PathBuf::from(dir).join("posterman").join("state.json"));
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        if let Some(dir) = env::var_os("XDG_STATE_HOME")
            && !dir.is_empty()
        {
            let path = PathBuf::from(dir);
            if path.is_absolute() {
                return Some(path.join("posterman").join("state.json"));
            }
        }
        if let Some(home) = env::var_os("HOME")
            && !home.is_empty()
        {
            return Some(
                PathBuf::from(home)
                    .join(".local")
                    .join("state")
                    .join("posterman")
                    .join("state.json"),
            );
        }
        None
    }
}

#[derive(Default)]
struct DiskState {
    last_workspace: Option<PathBuf>,
    ui: UiPreferences,
    workspaces: BTreeMap<String, Vec<PinnedRequest>>,
    trusted_workspaces: BTreeSet<String>,
}

/// User-local persistent state: last opened workspace, UI preferences, per-workspace pins,
/// and trusted-workspace script permissions.
#[derive(Default)]
pub struct StateStore {
    storage_path: Option<PathBuf>,
    last_workspace: Option<PathBuf>,
    ui: UiPreferences,
    workspace_root: Option<PathBuf>,
    pins: Vec<PinnedRequest>,
    trusted_workspaces: BTreeSet<String>,
    pending_trust_changes: BTreeMap<String, bool>,
    last_workspace_dirty: bool,
    ui_dirty: bool,
    pins_dirty: bool,
    load_warning: Option<String>,
    /// Retained from `with_storage_path` so the immediate startup `open_workspace`
    /// does not re-read `state.json` a second (or third) time.
    initial_disk: Option<DiskState>,
}

impl StateStore {
    /// Load user state from an explicit path, or keep state in-memory only when `None`.
    pub fn with_storage_path(storage_path: Option<PathBuf>) -> Self {
        let mut store = Self {
            storage_path,
            ..Self::default()
        };
        if let Some(path) = store.storage_path.clone() {
            match load_disk_state(&path) {
                Ok(LoadOutcome::Loaded(disk)) => {
                    store.last_workspace = disk.last_workspace.clone();
                    store.ui = disk.ui;
                    store.trusted_workspaces = disk.trusted_workspaces.clone();
                    store.initial_disk = Some(disk);
                }
                Ok(LoadOutcome::Missing) => {
                    store.initial_disk = Some(DiskState::default());
                }
                Ok(LoadOutcome::Corrupt(reason)) => {
                    store.load_warning = Some(format!(
                        "Could not read saved state ({}): {reason}",
                        path.display()
                    ));
                    store.initial_disk = Some(DiskState::default());
                }
                Err(error) => {
                    store.load_warning = Some(format!(
                        "Could not read saved state ({}): {error:#}",
                        path.display()
                    ));
                }
            }
        }
        store
    }

    pub fn take_load_warning(&mut self) -> Option<String> {
        self.load_warning.take()
    }

    pub fn last_workspace(&self) -> Option<&Path> {
        self.last_workspace.as_deref()
    }

    pub fn ui_preferences(&self) -> UiPreferences {
        self.ui
    }

    pub fn set_ui_preferences(&mut self, prefs: UiPreferences) -> bool {
        if self.ui != prefs {
            self.ui = prefs;
            self.ui_dirty = true;
            true
        } else {
            false
        }
    }

    pub fn is_workspace_trusted(&self, root: &Path) -> bool {
        let key = workspace_key(root);
        self.trusted_workspaces.contains(&key)
    }

    pub fn trust_workspace(&mut self, root: &Path) -> bool {
        let key = workspace_key(root);
        if self.trusted_workspaces.insert(key.clone()) {
            self.pending_trust_changes.insert(key, true);
            true
        } else {
            false
        }
    }

    pub fn revoke_workspace_trust(&mut self, root: &Path) -> bool {
        let key = workspace_key(root);
        if self.trusted_workspaces.remove(&key) {
            self.pending_trust_changes.insert(key, false);
            true
        } else {
            false
        }
    }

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

    /// Switch the active workspace, loading its saved pins and recording it as `last_workspace`.
    pub fn open_workspace(&mut self, root: &Path) -> Result<()> {
        let _ = self.flush();
        let canonical = root.to_path_buf();
        let key = workspace_key(&canonical);
        let preloaded = if let Some(disk) = self.initial_disk.take() {
            Some(disk)
        } else if let Some(storage) = &self.storage_path {
            match load_disk_state(storage) {
                Ok(LoadOutcome::Loaded(disk)) => Some(disk),
                Ok(LoadOutcome::Missing | LoadOutcome::Corrupt(_)) => Some(DiskState::default()),
                Err(_) => None,
            }
        } else {
            None
        };
        let loaded_pins = preloaded
            .as_ref()
            .and_then(|disk| disk.workspaces.get(&key))
            .cloned()
            .unwrap_or_default();
        if let Some(disk) = &preloaded {
            self.trusted_workspaces = disk.trusted_workspaces.clone();
            for (k, &trusted) in &self.pending_trust_changes {
                if trusted {
                    self.trusted_workspaces.insert(k.clone());
                } else {
                    self.trusted_workspaces.remove(k);
                }
            }
        }
        self.workspace_root = Some(canonical.clone());
        self.pins = loaded_pins;
        self.pins_dirty = false;
        if self.last_workspace.as_deref() != Some(canonical.as_path()) {
            self.last_workspace = Some(canonical);
            self.last_workspace_dirty = true;
        }
        self.flush_with_disk(preloaded)
    }

    pub fn clear_workspace(&mut self) {
        let _ = self.flush();
        self.workspace_root = None;
        self.pins.clear();
        self.pins_dirty = false;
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
        if pin_index + 1 < self.pins.len() {
            self.pins.swap(pin_index, pin_index + 1);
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
        let mut unmatched_positions = Vec::new();

        // Pass 1: keep pins whose existing index still matches the block.
        for (pos, pin) in self.pins.iter_mut().enumerate() {
            if pin.path != path {
                continue;
            }
            if let Some(block) = doc.blocks.get(pin.block_index)
                && !claimed.contains(&pin.block_index)
                && pin.matches_block(block)
            {
                claimed.insert(pin.block_index);
                if pin.update_from_block(pin.block_index, block) {
                    changed = true;
                }
            } else {
                unmatched_positions.push(pos);
            }
        }

        // Pass 2: relocate shifted pins against unclaimed blocks.
        let mut still_unmatched = Vec::new();
        for pos in unmatched_positions {
            let pin = &self.pins[pos];
            let found = find_matching_block(pin, &doc.blocks, &claimed);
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
                        next_free += 1;
                    }
                    self.pins[pos].block_index = next_free;
                    next_free += 1;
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
        if pin.matches_block(block) {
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
                pin.block_index += delta;
                changed = true;
            }
        }
        if changed {
            self.pins_dirty = true;
        }
    }

    pub fn on_file_renamed(&mut self, old: &Path, new: &Path) {
        if old == new {
            return;
        }
        let mut changed = false;
        for pin in &mut self.pins {
            if pin.path == old {
                pin.path = new.to_path_buf();
                changed = true;
            }
        }
        if changed {
            self.pins_dirty = true;
        }
    }

    pub fn on_dir_renamed(&mut self, old: &Path, new: &Path) {
        if old == new {
            return;
        }
        let mut changed = false;
        for pin in &mut self.pins {
            if let Ok(rest) = pin.path.strip_prefix(old) {
                pin.path = new.join(rest);
                changed = true;
            }
        }
        if changed {
            self.pins_dirty = true;
        }
    }

    pub fn on_file_deleted(&mut self, path: &Path) {
        let before = self.pins.len();
        self.pins.retain(|pin| pin.path != path);
        if self.pins.len() != before {
            self.pins_dirty = true;
        }
    }

    pub fn on_dir_deleted(&mut self, path: &Path) {
        let before = self.pins.len();
        self.pins.retain(|pin| !pin.path.starts_with(path));
        if self.pins.len() != before {
            self.pins_dirty = true;
        }
    }

    /// Persist pending changes atomically, preserving other workspaces in `state.json`.
    pub fn flush(&mut self) -> Result<()> {
        self.flush_with_disk(None)
    }

    fn flush_with_disk(&mut self, preloaded: Option<DiskState>) -> Result<()> {
        if !self.last_workspace_dirty
            && !self.ui_dirty
            && !self.pins_dirty
            && self.pending_trust_changes.is_empty()
        {
            return Ok(());
        }
        let Some(storage) = &self.storage_path else {
            self.last_workspace_dirty = false;
            self.ui_dirty = false;
            self.pins_dirty = false;
            self.pending_trust_changes.clear();
            return Ok(());
        };
        let mut disk = match preloaded {
            Some(disk) => disk,
            None => match load_disk_state(storage)? {
                LoadOutcome::Loaded(disk) => disk,
                LoadOutcome::Missing | LoadOutcome::Corrupt(_) => DiskState::default(),
            },
        };
        if self.last_workspace_dirty {
            disk.last_workspace = self.last_workspace.clone();
        }
        if self.ui_dirty {
            disk.ui = self.ui;
        }
        if self.pins_dirty
            && let Some(root) = &self.workspace_root
        {
            let key = workspace_key(root);
            if self.pins.is_empty() {
                disk.workspaces.remove(&key);
            } else {
                disk.workspaces.insert(key, self.pins.clone());
            }
        }
        for (key, &trusted) in &self.pending_trust_changes {
            if trusted {
                disk.trusted_workspaces.insert(key.clone());
            } else {
                disk.trusted_workspaces.remove(key);
            }
        }
        save_disk_state(storage, &disk)?;
        self.initial_disk = None;
        self.last_workspace_dirty = false;
        self.ui_dirty = false;
        self.pins_dirty = false;
        self.pending_trust_changes.clear();
        Ok(())
    }
}

fn find_matching_block(
    pin: &PinnedRequest,
    blocks: &[RequestBlock],
    claimed: &BTreeSet<usize>,
) -> Option<usize> {
    // 1. Exact (name, method, url) match.
    if let Some(idx) = blocks.iter().enumerate().find_map(|(i, block)| {
        if claimed.contains(&i) {
            return None;
        }
        let (method, url) = block_signature(block);
        (block.name == pin.name && method == pin.method && url == pin.url).then_some(i)
    }) {
        return Some(idx);
    }

    // 2. Unique unclaimed name match (skip generic "Unnamed request" so unnamed blocks don't cross-match).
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

    // 3. Unique unclaimed (method, url) match.
    if pin.method.is_some() {
        let mut sig_matches = blocks.iter().enumerate().filter_map(|(i, block)| {
            if claimed.contains(&i) {
                return None;
            }
            let (method, url) = block_signature(block);
            (method == pin.method && url == pin.url).then_some(i)
        });
        if let Some(first) = sig_matches.next()
            && sig_matches.next().is_none()
        {
            return Some(first);
        }
    }

    None
}

fn workspace_key(root: &Path) -> String {
    root.to_string_lossy().into_owned()
}

#[derive(Deserialize)]
struct VersionHeader {
    version: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct StateFileV1 {
    version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_workspace: Option<String>,
    #[serde(default)]
    ui: UiPreferences,
    #[serde(default)]
    workspaces: BTreeMap<String, WorkspacePinsV1>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    trusted_workspaces: BTreeSet<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct WorkspacePinsV1 {
    #[serde(default)]
    pins: Vec<RawPinV1>,
}

#[derive(Default, Serialize, Deserialize)]
struct RawPinV1 {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    block_index: Option<usize>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
}

impl RawPinV1 {
    fn into_pin(self) -> Option<PinnedRequest> {
        let path = fs_safe::decode_posix_relative(self.path.as_deref()?)?;
        let block_index = self.block_index?;
        let name = self
            .name
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| UNNAMED_REQUEST.to_owned());
        let method = self.method.filter(|s| !s.is_empty());
        let url = self.url.filter(|s| !s.is_empty());
        Some(PinnedRequest {
            path,
            block_index,
            name,
            method,
            url,
        })
    }

    fn from_pin(pin: &PinnedRequest) -> Option<Self> {
        let path = fs_safe::encode_posix_relative(&pin.path)?;
        Some(Self {
            path: Some(path),
            block_index: Some(pin.block_index),
            name: Some(pin.name.clone()),
            method: pin.method.clone(),
            url: pin.url.clone(),
        })
    }
}

enum LoadOutcome {
    Missing,
    Loaded(DiskState),
    /// Unparseable JSON or malformed v1 structure; safe to replace on next save.
    Corrupt(String),
}

fn load_disk_state(path: &Path) -> Result<LoadOutcome> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LoadOutcome::Missing);
        }
        Err(error) => return Err(error).context("Could not inspect state file"),
    };
    if !metadata.is_file() || metadata.len() > MAX_STATE_BYTES {
        bail!("State file is not a regular file within size limits");
    }
    let bytes = fs_safe::read_bytes_bounded(path, MAX_STATE_BYTES, "State file", "4 MiB limit")?;
    let header: VersionHeader = match serde_json::from_slice(&bytes) {
        Ok(header) => header,
        Err(error) => {
            return Ok(LoadOutcome::Corrupt(format!(
                "State file is not valid JSON: {error}"
            )));
        }
    };
    let Some(version) = header.version else {
        return Ok(LoadOutcome::Corrupt("State file is missing version".into()));
    };
    if version != STATE_VERSION {
        bail!("Unsupported state file version: {version}");
    }
    let raw: StateFileV1 = match serde_json::from_slice(&bytes) {
        Ok(raw) => raw,
        Err(error) => {
            return Ok(LoadOutcome::Corrupt(format!(
                "State file structure is invalid: {error}"
            )));
        }
    };

    let last_workspace = raw
        .last_workspace
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    let mut workspaces = BTreeMap::new();
    for (ws_key, ws_pins) in raw.workspaces {
        let mut seen = BTreeSet::new();
        let mut pins = Vec::new();
        for item in ws_pins.pins {
            let Some(pin) = item.into_pin() else {
                continue;
            };
            if seen.insert((pin.path.clone(), pin.block_index)) {
                pins.push(pin);
            }
        }
        if !pins.is_empty() {
            workspaces.insert(ws_key, pins);
        }
    }

    let trusted_workspaces: BTreeSet<String> = raw
        .trusted_workspaces
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();

    Ok(LoadOutcome::Loaded(DiskState {
        last_workspace,
        ui: raw.ui,
        workspaces,
        trusted_workspaces,
    }))
}

fn save_disk_state(path: &Path, state: &DiskState) -> Result<()> {
    let parent = path
        .parent()
        .context("State path has no parent directory")?;
    fs::create_dir_all(parent).context("Could not create Posterman state directory")?;

    let mut workspaces = BTreeMap::new();
    for (ws_key, pins) in &state.workspaces {
        let encoded_pins: Vec<RawPinV1> = pins.iter().filter_map(RawPinV1::from_pin).collect();
        if !encoded_pins.is_empty() {
            workspaces.insert(ws_key.clone(), WorkspacePinsV1 { pins: encoded_pins });
        }
    }

    let file = StateFileV1 {
        version: STATE_VERSION,
        last_workspace: state
            .last_workspace
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned()),
        ui: state.ui,
        workspaces,
        trusted_workspaces: state.trusted_workspaces.clone(),
    };

    let bytes = serde_json::to_vec_pretty(&file).context("Could not serialize state JSON")?;
    fs_safe::write_atomic(path, &bytes, false).context("Could not replace state file")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser;
    use serde_json::json;

    fn sample_doc(text: &str) -> Document {
        parser::parse_document(text)
    }

    #[test]
    fn round_trips_last_workspace_and_pins_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("nested").join("state.json");
        let ws = Path::new("/tmp/ws-alpha");
        let doc = sample_doc("### Login\nPOST https://api.test/login\n\n### Broken\nGET\n");

        let mut store = StateStore::with_storage_path(Some(storage.clone()));
        assert!(store.last_workspace().is_none());
        store.open_workspace(ws).unwrap();
        assert!(store.toggle(Path::new("auth/login.http"), 0, &doc.blocks[0]));
        assert!(store.toggle(Path::new("auth/login.http"), 1, &doc.blocks[1]));
        store.flush().unwrap();

        let mut reloaded = StateStore::with_storage_path(Some(storage));
        assert_eq!(reloaded.last_workspace(), Some(ws));
        reloaded.open_workspace(ws).unwrap();
        assert_eq!(reloaded.pins().len(), 2);
        assert_eq!(reloaded.pins()[0].path, Path::new("auth/login.http"));
        assert_eq!(reloaded.pins()[0].name, "Login");
        assert_eq!(reloaded.pins()[0].method.as_deref(), Some("POST"));
        assert_eq!(
            reloaded.pins()[0].url.as_deref(),
            Some("https://api.test/login")
        );
        assert_eq!(reloaded.pins()[1].name, "Broken");
        assert_eq!(reloaded.pins()[1].method, None);
    }

    #[test]
    fn saving_one_workspace_preserves_other_workspaces() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("state.json");
        let ws_a = Path::new("/tmp/ws-a");
        let ws_b = Path::new("/tmp/ws-b");
        let doc_a = sample_doc("### A\nGET https://a.test\n");
        let doc_b = sample_doc("### B\nPOST https://b.test\n");

        // Simulate two independent windows sharing the same state.json.
        let mut store_a = StateStore::with_storage_path(Some(storage.clone()));
        store_a.open_workspace(ws_a).unwrap();
        store_a.toggle(Path::new("a.http"), 0, &doc_a.blocks[0]);
        store_a.flush().unwrap();

        let mut store_b = StateStore::with_storage_path(Some(storage.clone()));
        store_b.open_workspace(ws_b).unwrap();
        store_b.toggle(Path::new("b.http"), 0, &doc_b.blocks[0]);
        store_b.flush().unwrap();

        // Now window A modifies its pins again; window B's pins and last_workspace remain intact.
        store_a.toggle(Path::new("a2.http"), 0, &doc_a.blocks[0]);
        store_a.flush().unwrap();

        let mut verify = StateStore::with_storage_path(Some(storage));
        assert_eq!(verify.last_workspace(), Some(ws_b));
        verify.open_workspace(ws_a).unwrap();
        assert_eq!(verify.pins().len(), 2);
        verify.open_workspace(ws_b).unwrap();
        assert_eq!(verify.pins().len(), 1);
        assert_eq!(verify.pins()[0].name, "B");
    }

    #[test]
    fn corrupt_state_file_falls_back_cleanly_with_warning() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("state.json");
        fs::write(&storage, "{ not json").unwrap();

        let mut store = StateStore::with_storage_path(Some(storage.clone()));
        assert!(store.last_workspace().is_none());
        assert!(store.pins().is_empty());
        assert!(store.take_load_warning().is_some());

        // Subsequent save overwrites corrupt file cleanly.
        let ws = Path::new("/tmp/ws-clean");
        store.open_workspace(ws).unwrap();
        let reloaded = StateStore::with_storage_path(Some(storage));
        assert_eq!(reloaded.last_workspace(), Some(ws));
    }

    #[test]
    fn rejects_invalid_and_escaping_paths_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("state.json");
        let ws = Path::new("/tmp/ws-safe");
        fs::write(
            &storage,
            serde_json::to_string(&json!({
                "version": 1,
                "workspaces": {
                    "/tmp/ws-safe": {
                        "pins": [
                            { "path": "../escape.http", "block_index": 0, "name": "Bad1" },
                            { "path": "/etc/passwd", "block_index": 0, "name": "Bad2" },
                            { "path": "C:/win/abs.http", "block_index": 0, "name": "Bad3" },
                            { "path": "ok/good.http", "block_index": 2, "name": "Good", "method": "GET", "url": "https://ok" }
                        ]
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let mut store = StateStore::with_storage_path(Some(storage));
        store.open_workspace(ws).unwrap();
        assert_eq!(store.pins().len(), 1);
        assert_eq!(store.pins()[0].path, Path::new("ok/good.http"));
        assert_eq!(store.pins()[0].block_index, 2);
    }

    #[test]
    fn reconciles_shifted_renamed_and_missing_blocks_without_wiping_mid_edit() {
        let mut store = StateStore::with_storage_path(None);
        let original = sample_doc(
            "### First\nGET https://api.test/1\n\n### Second\nPOST https://api.test/2\n",
        );
        store.toggle(Path::new("api.http"), 1, &original.blocks[1]);

        // Inserting a block above shifts "Second" from index 1 to index 2.
        let shifted = sample_doc(
            "### Inserted\nGET https://api.test/0\n\n### First\nGET https://api.test/1\n\n### Second\nPOST https://api.test/2\n",
        );
        assert_eq!(store.resolve_for_jump(0, &shifted), Some(2));
        assert_eq!(store.pins()[0].block_index, 2);

        // Renaming the ### heading while keeping method+url keeps tracking the block.
        let renamed = sample_doc(
            "### Inserted\nGET https://api.test/0\n\n### First\nGET https://api.test/1\n\n### Create item\nPOST https://api.test/2\n",
        );
        assert_eq!(store.resolve_for_jump(0, &renamed), Some(2));
        assert_eq!(store.pins()[0].name, "Create item");

        // Temporarily emptying the buffer must NOT delete the pin.
        let empty = sample_doc("");
        assert!(!store.reconcile_file(Path::new("api.http"), &empty));
        assert_eq!(store.pins().len(), 1);

        // When the pinned block is genuinely removed, resolve_for_jump returns None without hijacking another block.
        let removed = sample_doc("### First\nGET https://api.test/1\n");
        assert_eq!(store.resolve_for_jump(0, &removed), None);
        assert_eq!(store.pins().len(), 1);
    }

    #[test]
    fn shifted_pins_do_not_adopt_neighbours_with_the_same_method_and_url() {
        let path = Path::new("gql.http");
        let mut store = StateStore::with_storage_path(None);
        let before = sample_doc(
            "### Get user\nPOST https://x/graphql\n\n### List users\nPOST https://x/graphql\n",
        );
        store.toggle(path, 1, &before.blocks[1]);

        let inserted_above = sample_doc(
            "### Create user\nPOST https://x/graphql\n\n### Get user\nPOST https://x/graphql\n\n### List users\nPOST https://x/graphql\n",
        );
        assert_eq!(store.resolve_for_jump(0, &inserted_above), Some(2));
        assert_eq!(store.pins()[0].name, "List users");

        let removed_above = sample_doc("### List users\nPOST https://x/graphql\n");
        assert_eq!(store.resolve_for_jump(0, &removed_above), Some(0));
        assert_eq!(store.pins()[0].name, "List users");

        // A renamed heading with an ambiguous method/url is reported missing rather than guessed.
        let renamed = sample_doc(
            "### Get user\nPOST https://x/graphql\n\n### All users\nPOST https://x/graphql\n",
        );
        assert_eq!(store.resolve_for_jump(0, &renamed), None);
        assert_eq!(store.pins()[0].name, "List users");
    }

    #[test]
    fn unnamed_pins_are_not_matched_by_name_alone() {
        let path = Path::new("unnamed.http");
        let mut store = StateStore::with_storage_path(None);
        let before = sample_doc("### Named\nGET https://n\n\n###\nGET https://b\n");
        store.toggle(path, 1, &before.blocks[1]);
        assert_eq!(store.pins()[0].name, "Unnamed request");

        let inserted_above =
            sample_doc("### Named\nGET https://n\n\n###\nGET https://a\n\n###\nGET https://b\n");
        assert_eq!(store.resolve_for_jump(0, &inserted_above), Some(2));
        assert_eq!(store.pins()[0].url.as_deref(), Some("https://b"));
    }

    #[test]
    fn handles_duplicate_names_and_block_splits() {
        let mut store = StateStore::with_storage_path(None);
        let doc =
            sample_doc("### Ping\nGET https://api.test/a\n\n### Ping\nGET https://api.test/b\n");
        store.toggle(Path::new("dup.http"), 0, &doc.blocks[0]);
        store.toggle(Path::new("dup.http"), 1, &doc.blocks[1]);
        assert_eq!(store.pins().len(), 2);

        // Splitting block 0 into two blocks shifts block 1 to index 2.
        store.on_blocks_inserted(Path::new("dup.http"), 0, 1);
        assert_eq!(store.pins()[0].block_index, 0);
        assert_eq!(store.pins()[1].block_index, 2);
    }

    #[test]
    fn file_and_dir_rename_delete_and_reordering_work() {
        let mut store = StateStore::with_storage_path(None);
        let doc = sample_doc("### One\nGET https://a\n\n### Two\nGET https://b\n");
        store.toggle(Path::new("auth/login.http"), 0, &doc.blocks[0]);
        store.toggle(Path::new("users.http"), 1, &doc.blocks[1]);

        assert!(store.move_down(0));
        assert_eq!(store.pins()[0].path, Path::new("users.http"));
        assert!(store.move_up(1));
        assert_eq!(store.pins()[0].path, Path::new("auth/login.http"));

        store.on_dir_renamed(Path::new("auth"), Path::new("security"));
        assert_eq!(store.pins()[0].path, Path::new("security/login.http"));

        store.on_file_renamed(Path::new("users.http"), Path::new("people.http"));
        assert_eq!(store.pins()[1].path, Path::new("people.http"));

        store.on_file_deleted(Path::new("people.http"));
        assert_eq!(store.pins().len(), 1);

        store.on_dir_deleted(Path::new("security"));
        assert!(store.pins().is_empty());
    }

    #[test]
    fn on_block_renamed_updates_pin_even_with_duplicate_method_and_url() {
        let path = Path::new("graphql.http");
        let mut store = StateStore::with_storage_path(None);
        let before = sample_doc(
            "### Get user\nPOST https://api.test/graphql\n\n### List users\nPOST https://api.test/graphql\n",
        );
        store.toggle(path, 1, &before.blocks[1]);
        assert_eq!(store.pins()[0].name, "List users");

        let after = sample_doc(
            "### Get user\nPOST https://api.test/graphql\n\n### All users\nPOST https://api.test/graphql\n",
        );
        assert!(store.on_block_renamed(path, 1, &after.blocks[1]));
        assert_eq!(store.pins()[0].name, "All users");
        assert_eq!(store.pins()[0].block_index, 1);
        assert_eq!(store.resolve_for_jump(0, &after), Some(1));
    }

    #[test]
    fn flush_refuses_to_overwrite_unsupported_state_version() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("state.json");
        let future_json = r#"{"version":99,"workspaces":{"/other":{"pins":[]}}}"#;
        fs::write(&storage, future_json).unwrap();

        let mut store = StateStore::with_storage_path(Some(storage.clone()));
        assert!(store.take_load_warning().is_some());
        let ws = Path::new("/tmp/ws-v1");
        assert!(store.open_workspace(ws).is_err());
        assert_eq!(fs::read_to_string(&storage).unwrap(), future_json);
    }

    #[test]
    fn round_trips_ui_preferences_and_defaults_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("state.json");

        // Legacy v1 state file without "ui" loads defaults cleanly.
        fs::write(&storage, r#"{"version":1,"workspaces":{}}"#).unwrap();
        let mut store = StateStore::with_storage_path(Some(storage.clone()));
        assert_eq!(store.ui_preferences(), UiPreferences::default());

        let custom = UiPreferences {
            dark: false,
            split: SplitPreference::Vertical,
            sidebar_open: false,
            editor_mode: EditorModePreference::Raw,
        };
        assert!(store.set_ui_preferences(custom));
        assert!(!store.set_ui_preferences(custom));
        store.flush().unwrap();

        let reloaded = StateStore::with_storage_path(Some(storage));
        assert_eq!(reloaded.ui_preferences(), custom);
    }

    #[test]
    fn reconcile_prevents_unmatched_pin_colliding_with_relocated_pin_and_ignores_noop_renames() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("state.json");
        let ws = Path::new("/tmp/ws-reconcile");
        let path = Path::new("api.http");

        let mut store = StateStore::with_storage_path(Some(storage.clone()));
        store.open_workspace(ws).unwrap();
        let original =
            sample_doc("### Alpha\nGET https://api.test/a\n\n### Beta\nGET https://api.test/b\n");
        store.toggle(path, 0, &original.blocks[0]);
        store.toggle(path, 1, &original.blocks[1]);
        store.flush().unwrap();

        // No-op file/dir renames do not mark pins dirty.
        store.on_file_renamed(path, path);
        assert!(!store.pins_dirty);
        store.on_dir_renamed(Path::new("api"), Path::new("api"));
        assert!(!store.pins_dirty);

        // Deleting Alpha shifts Beta onto index 0. Alpha must NOT stay on index 0 and collide.
        let after_delete = sample_doc("### Beta\nGET https://api.test/b\n");
        assert!(store.reconcile_file(path, &after_delete));
        assert_eq!(store.pins().len(), 2);
        assert_eq!(store.pins()[1].name, "Beta");
        assert_eq!(store.pins()[1].block_index, 0);
        assert_ne!(store.pins()[0].block_index, 0);
        assert_eq!(store.resolve_for_jump(0, &after_delete), None);
        assert_eq!(store.resolve_for_jump(1, &after_delete), Some(0));

        // Both pins survive save & reload because their (path, block_index) pairs are distinct.
        store.flush().unwrap();
        let mut reloaded = StateStore::with_storage_path(Some(storage));
        reloaded.open_workspace(ws).unwrap();
        assert_eq!(reloaded.pins().len(), 2);
        assert_eq!(reloaded.resolve_for_jump(1, &after_delete), Some(0));

        // Restoring Alpha snaps both pins cleanly back to indices 0 and 1.
        assert!(reloaded.reconcile_file(path, &original));
        assert_eq!(reloaded.pins()[0].block_index, 0);
        assert_eq!(reloaded.pins()[1].block_index, 1);
    }

    #[test]
    fn round_trips_trusted_workspaces_and_defaults_empty_for_legacy_state() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("state.json");
        let ws_a = Path::new("/tmp/ws-a");
        let ws_b = Path::new("/tmp/ws-b");

        // Legacy state.json without `trusted_workspaces` loads with an empty set.
        fs::write(&storage, r#"{"version":1,"workspaces":{}}"#).unwrap();
        let mut store = StateStore::with_storage_path(Some(storage.clone()));
        assert!(!store.is_workspace_trusted(ws_a));
        assert!(store.trust_workspace(ws_a));
        assert!(!store.trust_workspace(ws_a));
        assert!(store.trust_workspace(ws_b));
        store.flush().unwrap();

        let mut reloaded = StateStore::with_storage_path(Some(storage.clone()));
        assert!(reloaded.is_workspace_trusted(ws_a));
        assert!(reloaded.is_workspace_trusted(ws_b));
        assert!(reloaded.revoke_workspace_trust(ws_a));
        assert!(!reloaded.revoke_workspace_trust(ws_a));
        reloaded.flush().unwrap();

        let final_store = StateStore::with_storage_path(Some(storage));
        assert!(!final_store.is_workspace_trusted(ws_a));
        assert!(final_store.is_workspace_trusted(ws_b));
    }

    #[test]
    fn open_workspace_preserves_preferences_and_trust_flushed_before_first_open() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("state.json");
        let ws = Path::new("/tmp/ws-pref");

        // Seed state.json with default preferences (dark=true) and no trusted workspaces.
        let mut seed = StateStore::with_storage_path(Some(storage.clone()));
        seed.open_workspace(Path::new("/tmp/ws-old")).unwrap();

        // Reload (populates `initial_disk`), then change UI prefs and trust BEFORE `open_workspace`.
        let mut store = StateStore::with_storage_path(Some(storage.clone()));
        let mut custom_ui = store.ui_preferences();
        custom_ui.dark = false;
        custom_ui.sidebar_open = false;
        store.set_ui_preferences(custom_ui);
        store.trust_workspace(ws);
        store.flush().unwrap();

        // Opening a workspace must not revert the flushed UI preferences or trust from stale `initial_disk`.
        store.open_workspace(ws).unwrap();
        assert!(store.is_workspace_trusted(ws));
        assert_eq!(store.ui_preferences(), custom_ui);

        let reloaded = StateStore::with_storage_path(Some(storage));
        assert!(reloaded.is_workspace_trusted(ws));
        assert_eq!(reloaded.ui_preferences(), custom_ui);
    }

    #[test]
    fn unmatched_pin_does_not_squat_on_live_unpinned_block_index() {
        let path = Path::new("api.http");
        let mut store = StateStore::with_storage_path(None);
        let original =
            sample_doc("### Alpha\nGET https://api.test/a\n\n### Beta\nGET https://api.test/b\n");
        // Pin ONLY Alpha (index 0); Beta (index 1) is unpinned.
        store.toggle(path, 0, &original.blocks[0]);

        // Deleting Alpha shifts Beta onto index 0.
        let after_delete = sample_doc("### Beta\nGET https://api.test/b\n");
        assert!(store.reconcile_file(path, &after_delete));

        // Unmatched Alpha must be parked past live indices (>= 1), not squatting on Beta's index 0.
        assert!(store.pins()[0].block_index >= after_delete.blocks.len());
        assert!(!store.pinned_indices_for_file(path).contains(&0));

        // Pinning Beta must add a second pin rather than removing Alpha's pin.
        assert!(store.toggle(path, 0, &after_delete.blocks[0]));
        assert_eq!(store.pins().len(), 2);
        assert_eq!(store.pins()[0].name, "Alpha");
        assert_eq!(store.pins()[1].name, "Beta");
        assert_eq!(store.pins()[1].block_index, 0);

        // Renaming Beta must only update Beta's pin, never Alpha's.
        let renamed = sample_doc("### Beta v2\nGET https://api.test/b\n");
        assert!(store.on_block_renamed(path, 0, &renamed.blocks[0]));
        assert_eq!(store.pins()[0].name, "Alpha");
        assert_eq!(store.pins()[1].name, "Beta v2");
    }
}
