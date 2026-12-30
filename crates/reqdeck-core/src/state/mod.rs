mod disk;
mod pins;
mod prefs;

pub use disk::default_storage_path;
pub use pins::PinnedRequest;
pub use prefs::{
    DEFAULT_EDITOR_FONT_SIZE, EditorModePreference, FontPreferences, MAX_EDITOR_FONT_SIZE,
    MIN_EDITOR_FONT_SIZE, SplitPreference, UiFontPreset, UiPreferences, clamp_editor_font_size,
};

use crate::finder::RequestTarget;
use anyhow::Result;
use disk::{
    DiskState, LoadOutcome, canonicalize_workspace_root, load_disk_state, save_disk_state,
    workspace_key,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Default)]
pub struct StateStore {
    storage_path: Option<PathBuf>,
    last_workspace: Option<PathBuf>,
    ui: UiPreferences,
    workspace_root: Option<PathBuf>,
    pins: Vec<PinnedRequest>,
    last_env: Option<PathBuf>,
    last_request: Option<RequestTarget>,
    trusted_workspaces: BTreeSet<String>,
    pending_trust_changes: BTreeMap<String, bool>,
    ui_dirty: bool,
    pins_dirty: bool,
    last_env_dirty: bool,
    last_request_dirty: bool,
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
                    store.ui = disk.ui.clone();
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

    pub fn last_env(&self) -> Option<&Path> {
        self.last_env.as_deref()
    }

    pub fn set_last_env(&mut self, env: Option<PathBuf>) -> bool {
        let sanitized = env.filter(|path| {
            crate::env::is_env_file_path(path)
                && crate::fs_safe::encode_posix_relative(path).is_some()
        });
        if self.last_env != sanitized {
            self.last_env = sanitized;
            self.last_env_dirty = true;
            true
        } else {
            false
        }
    }

    pub fn last_request(&self) -> Option<&RequestTarget> {
        self.last_request.as_ref()
    }

    pub fn set_last_request(&mut self, target: Option<RequestTarget>) -> bool {
        let sanitized =
            target.filter(|req| crate::fs_safe::encode_posix_relative(&req.path).is_some());
        if self.last_request != sanitized {
            self.last_request = sanitized;
            self.last_request_dirty = true;
            true
        } else {
            false
        }
    }

    pub fn ui_preferences(&self) -> &UiPreferences {
        &self.ui
    }

    pub fn set_ui_preferences(&mut self, prefs: UiPreferences) -> bool {
        let prefs = prefs.sanitized();
        if self.ui != prefs {
            self.ui = prefs;
            self.ui_dirty = true;
            true
        } else {
            false
        }
    }

    fn workspace_key_for(&self, root: &Path) -> String {
        if self.workspace_root.as_deref() == Some(root) {
            workspace_key(root)
        } else {
            workspace_key(&canonicalize_workspace_root(root))
        }
    }

    pub fn is_workspace_trusted(&self, root: &Path) -> bool {
        let key = self.workspace_key_for(root);
        self.trusted_workspaces.contains(&key)
    }

    pub fn trust_workspace(&mut self, root: &Path) -> bool {
        let key = self.workspace_key_for(root);
        if self.trusted_workspaces.insert(key.clone()) {
            self.pending_trust_changes.insert(key, true);
            true
        } else {
            false
        }
    }

    pub fn revoke_workspace_trust(&mut self, root: &Path) -> bool {
        let key = self.workspace_key_for(root);
        if self.trusted_workspaces.remove(&key) {
            self.pending_trust_changes.insert(key, false);
            true
        } else {
            false
        }
    }

    /// Switch the active workspace, loading its saved pins and recording it as `last_workspace`.
    /// Pending edits from the previous workspace are flushed first; on any flush or persistence
    /// failure, in-memory state remains untouched.
    pub fn open_workspace(&mut self, root: &Path) -> Result<()> {
        self.flush()?;
        let canonical = canonicalize_workspace_root(root);
        let key = workspace_key(&canonical);
        let preloaded = if let Some(disk) = &self.initial_disk {
            Some(disk.clone())
        } else if let Some(storage) = &self.storage_path {
            Some(match load_disk_state(storage)? {
                LoadOutcome::Loaded(disk) => disk,
                LoadOutcome::Missing | LoadOutcome::Corrupt(_) => DiskState::default(),
            })
        } else {
            None
        };
        let next_ws = preloaded
            .as_ref()
            .and_then(|disk| disk.workspaces.get(&key))
            .cloned()
            .unwrap_or_default();
        let next_trusted = preloaded
            .as_ref()
            .map(|disk| disk.trusted_workspaces.clone());
        let last_workspace_changed = self.last_workspace.as_deref() != Some(canonical.as_path());
        if last_workspace_changed && let Some(storage) = &self.storage_path {
            let mut disk = preloaded.unwrap_or_default();
            disk.last_workspace = Some(canonical.clone());
            save_disk_state(storage, &disk)?;
        }
        if let Some(trusted) = next_trusted {
            self.trusted_workspaces = trusted;
        }
        self.workspace_root = Some(canonical.clone());
        self.pins = next_ws.pins;
        self.last_env = next_ws.last_env;
        self.last_request = next_ws.last_request;
        self.pins_dirty = false;
        self.last_env_dirty = false;
        self.last_request_dirty = false;
        if last_workspace_changed {
            self.last_workspace = Some(canonical);
        }
        self.initial_disk = None;
        Ok(())
    }

    /// Persist pending changes atomically, preserving other workspaces in `state.json`.
    pub fn flush(&mut self) -> Result<()> {
        if !self.ui_dirty
            && !self.pins_dirty
            && !self.last_env_dirty
            && !self.last_request_dirty
            && self.pending_trust_changes.is_empty()
        {
            return Ok(());
        }
        let Some(storage) = &self.storage_path else {
            self.ui_dirty = false;
            self.pins_dirty = false;
            self.last_env_dirty = false;
            self.last_request_dirty = false;
            self.pending_trust_changes.clear();
            return Ok(());
        };
        let mut disk = match load_disk_state(storage)? {
            LoadOutcome::Loaded(disk) => disk,
            LoadOutcome::Missing | LoadOutcome::Corrupt(_) => DiskState::default(),
        };
        if self.ui_dirty {
            disk.ui = self.ui.clone();
        }
        if (self.pins_dirty || self.last_env_dirty || self.last_request_dirty)
            && let Some(root) = &self.workspace_root
        {
            let key = workspace_key(root);
            let entry = disk.workspaces.entry(key.clone()).or_default();
            if self.pins_dirty {
                entry.pins = self.pins.clone();
            }
            if self.last_env_dirty {
                entry.last_env = self.last_env.clone();
            }
            if self.last_request_dirty {
                entry.last_request = self.last_request.clone();
            }
            if entry.is_empty() {
                disk.workspaces.remove(&key);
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
        self.ui_dirty = false;
        self.pins_dirty = false;
        self.last_env_dirty = false;
        self.last_request_dirty = false;
        self.pending_trust_changes.clear();
        Ok(())
    }

    pub fn apply_path_mutation(&mut self, mutation: crate::fs_safe::PathMutation<'_>) {
        use crate::fs_safe::PathMutation;

        if mutation.is_noop() {
            return;
        }
        let mut pins_changed = false;
        match mutation {
            PathMutation::FileDeleted(_) | PathMutation::DirDeleted(_) => {
                let before = self.pins.len();
                self.pins.retain(|pin| !mutation.matches_deleted(&pin.path));
                pins_changed = self.pins.len() != before;
                if self
                    .last_request
                    .as_ref()
                    .is_some_and(|req| mutation.matches_deleted(&req.path))
                {
                    self.last_request = None;
                    self.last_request_dirty = true;
                }
                if self
                    .last_env
                    .as_ref()
                    .is_some_and(|env| mutation.matches_deleted(env))
                {
                    self.last_env = None;
                    self.last_env_dirty = true;
                }
            }
            PathMutation::FileRenamed { .. } | PathMutation::DirRenamed { .. } => {
                for pin in &mut self.pins {
                    if let Some(next) = mutation.rewrite(&pin.path) {
                        pin.path = next;
                        pins_changed = true;
                    }
                }
                if let Some(req) = &mut self.last_request
                    && let Some(next) = mutation.rewrite(&req.path)
                {
                    req.path = next;
                    self.last_request_dirty = true;
                }
                if let Some(env) = &self.last_env
                    && let Some(next) = mutation.rewrite(env)
                {
                    let valid = crate::env::is_env_file_path(&next)
                        && crate::fs_safe::encode_posix_relative(&next).is_some();
                    self.last_env = valid.then_some(next);
                    self.last_env_dirty = true;
                }
            }
        }
        if pins_changed {
            self.pins_dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::PathMutation;
    use crate::parser;
    use crate::parser::Document;
    use serde_json::json;
    use std::fs;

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
                "ui": UiPreferences::default(),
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

        store.apply_path_mutation(PathMutation::DirRenamed {
            old: Path::new("auth"),
            new: Path::new("security"),
        });
        assert_eq!(store.pins()[0].path, Path::new("security/login.http"));

        store.apply_path_mutation(PathMutation::FileRenamed {
            old: Path::new("users.http"),
            new: Path::new("people.http"),
        });
        assert_eq!(store.pins()[1].path, Path::new("people.http"));

        store.apply_path_mutation(PathMutation::FileDeleted(Path::new("people.http")));
        assert_eq!(store.pins().len(), 1);

        store.apply_path_mutation(PathMutation::DirDeleted(Path::new("security")));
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
    fn round_trips_ui_preferences() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("state.json");

        let mut store = StateStore::with_storage_path(Some(storage.clone()));
        assert_eq!(store.ui_preferences(), &UiPreferences::default());

        let custom = UiPreferences {
            dark: false,
            split: SplitPreference::Vertical,
            sidebar_open: false,
            editor_mode: EditorModePreference::Raw,
            editor_word_wrap: true,
            fonts: FontPreferences {
                ui_font: UiFontPreset::Inter,
                mono_family: Some("JetBrains Mono".into()),
                editor_font_size: 16.0,
            },
        };
        assert!(store.set_ui_preferences(custom.clone()));
        assert!(!store.set_ui_preferences(custom.clone()));
        store.flush().unwrap();

        let reloaded = StateStore::with_storage_path(Some(storage));
        assert_eq!(reloaded.ui_preferences(), &custom);
    }

    #[test]
    fn sanitizes_font_preferences_on_set_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("state.json");
        let mut store = StateStore::with_storage_path(Some(storage.clone()));

        let dirty = UiPreferences {
            fonts: FontPreferences {
                ui_font: UiFontPreset::NotoSans,
                mono_family: Some("  Fira Code  ".into()),
                editor_font_size: 99.0,
            },
            ..UiPreferences::default()
        };
        assert!(store.set_ui_preferences(dirty));
        assert_eq!(store.ui_preferences().fonts.ui_font, UiFontPreset::NotoSans);
        assert_eq!(
            store.ui_preferences().fonts.mono_family.as_deref(),
            Some("Fira Code")
        );
        assert_eq!(
            store.ui_preferences().fonts.editor_font_size,
            MAX_EDITOR_FONT_SIZE
        );

        let blank_mono = UiPreferences {
            fonts: FontPreferences {
                ui_font: UiFontPreset::Geist,
                mono_family: Some("   ".into()),
                editor_font_size: 14.0,
            },
            ..UiPreferences::default()
        };
        assert!(store.set_ui_preferences(blank_mono));
        assert_eq!(store.ui_preferences().fonts.mono_family, None);

        assert_eq!(clamp_editor_font_size(f32::NAN), DEFAULT_EDITOR_FONT_SIZE);
        assert_eq!(clamp_editor_font_size(4.0), MIN_EDITOR_FONT_SIZE);
        assert_eq!(clamp_editor_font_size(14.3), 14.5);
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
        store.apply_path_mutation(PathMutation::FileRenamed {
            old: path,
            new: path,
        });
        assert!(!store.pins_dirty);
        store.apply_path_mutation(PathMutation::DirRenamed {
            old: Path::new("api"),
            new: Path::new("api"),
        });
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
    fn round_trips_trusted_workspaces() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("state.json");
        let ws_a = Path::new("/tmp/ws-a");
        let ws_b = Path::new("/tmp/ws-b");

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
        let mut custom_ui = store.ui_preferences().clone();
        custom_ui.dark = false;
        custom_ui.sidebar_open = false;
        store.set_ui_preferences(custom_ui.clone());
        store.trust_workspace(ws);
        store.flush().unwrap();

        // Opening a workspace must not revert the flushed UI preferences or trust from stale `initial_disk`.
        store.open_workspace(ws).unwrap();
        assert!(store.is_workspace_trusted(ws));
        assert_eq!(store.ui_preferences(), &custom_ui);

        let reloaded = StateStore::with_storage_path(Some(storage));
        assert!(reloaded.is_workspace_trusted(ws));
        assert_eq!(reloaded.ui_preferences(), &custom_ui);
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

    #[test]
    fn partial_or_missing_ui_prefs_and_utf8_bom_preserve_pins_and_trust() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("state.json");
        let ws = dir.path().join("ws");
        fs::create_dir(&ws).unwrap();
        let canonical_ws = fs::canonicalize(&ws).unwrap();

        // Missing `ui` fields + partial `fonts` + UTF-8 BOM prefix.
        let mut raw = vec![0xEF, 0xBB, 0xBF];
        raw.extend_from_slice(
            serde_json::to_string(&json!({
                "ui": {
                    "dark": false,
                    "fonts": { "ui_font": "inter" }
                },
                "workspaces": {
                    canonical_ws.to_string_lossy(): {
                        "pins": [
                            { "path": "api.http", "block_index": 0, "name": "Health", "method": "GET", "url": "https://api.test/health" }
                        ]
                    }
                },
                "trusted_workspaces": [canonical_ws.to_string_lossy()]
            }))
            .unwrap()
            .as_bytes(),
        );
        fs::write(&storage, &raw).unwrap();

        let mut store = StateStore::with_storage_path(Some(storage.clone()));
        assert!(store.take_load_warning().is_none());
        assert!(!store.ui_preferences().dark);
        assert_eq!(store.ui_preferences().split, UiPreferences::default().split);
        assert!(store.ui_preferences().sidebar_open);
        assert_eq!(store.ui_preferences().fonts.ui_font, UiFontPreset::Inter);
        assert_eq!(
            store.ui_preferences().fonts.editor_font_size,
            DEFAULT_EDITOR_FONT_SIZE
        );
        assert!(store.is_workspace_trusted(&ws));

        // Opening via a non-canonical path (`ws/./../ws`) must still match canonical pins & trust.
        let non_canonical = ws.join(".").join("..").join("ws");
        store.open_workspace(&non_canonical).unwrap();
        assert_eq!(store.last_workspace(), Some(canonical_ws.as_path()));
        assert_eq!(store.pins().len(), 1);
        assert_eq!(store.pins()[0].name, "Health");
        assert!(store.is_workspace_trusted(&non_canonical));

        // Completely missing `ui` key also falls back to defaults without losing pins/trust.
        fs::write(
            &storage,
            serde_json::to_string(&json!({
                "trusted_workspaces": [canonical_ws.to_string_lossy()]
            }))
            .unwrap(),
        )
        .unwrap();
        let mut reloaded = StateStore::with_storage_path(Some(storage));
        assert!(reloaded.take_load_warning().is_none());
        assert_eq!(reloaded.ui_preferences(), &UiPreferences::default());
        assert!(reloaded.is_workspace_trusted(&ws));
    }

    #[test]
    fn open_workspace_preserves_state_when_flush_fails() {
        let dir = tempfile::tempdir().unwrap();
        // Point storage_path at a directory so reading/writing state.json fails cleanly.
        let bad_storage = dir.path().join("state_dir");
        fs::create_dir(&bad_storage).unwrap();

        let ws_a = dir.path().join("ws_a");
        let ws_b = dir.path().join("ws_b");
        fs::create_dir(&ws_a).unwrap();
        fs::create_dir(&ws_b).unwrap();

        let mut store = StateStore::with_storage_path(Some(bad_storage));
        let doc = sample_doc("### Ping\nGET https://api.test/ping\n");
        store.workspace_root = Some(fs::canonicalize(&ws_a).unwrap());
        store.toggle(Path::new("api.http"), 0, &doc.blocks[0]);
        assert!(store.pins_dirty);

        // open_workspace must propagate flush error and keep existing workspace + dirty pins intact.
        assert!(store.open_workspace(&ws_b).is_err());
        assert_eq!(
            store.workspace_root.as_deref(),
            Some(fs::canonicalize(&ws_a).unwrap().as_path())
        );
        assert_eq!(store.pins().len(), 1);
        assert!(store.pins_dirty);
    }

    #[test]
    fn duplicate_names_relocate_to_exact_match_on_shift_and_track_inplace_url_edits() {
        let path = Path::new("dup.http");
        let mut store = StateStore::with_storage_path(None);
        let original =
            sample_doc("### Ping\nGET https://api.test/a\n\n### Ping\nGET https://api.test/b\n");
        store.toggle(path, 1, &original.blocks[1]);

        // Inserting a block above shifts `(Ping, /a)` onto index 1 and `(Ping, /b)` onto index 2.
        // Pass 1 must relocate the pin to index 2 instead of hijacking `(Ping, /a)` at index 1.
        let shifted = sample_doc(
            "### Zero\nGET https://api.test/0\n\n### Ping\nGET https://api.test/a\n\n### Ping\nGET https://api.test/b\n",
        );
        assert_eq!(store.resolve_for_jump(0, &shifted), Some(2));
        assert_eq!(store.pins()[0].block_index, 2);
        assert_eq!(store.pins()[0].url.as_deref(), Some("https://api.test/b"));

        // Editing the pinned block's URL in place still tracks it at index 2 via name-only fallback.
        let edited = sample_doc(
            "### Zero\nGET https://api.test/0\n\n### Ping\nGET https://api.test/a\n\n### Ping\nGET https://api.test/b2\n",
        );
        assert_eq!(store.resolve_for_jump(0, &edited), Some(2));
        assert_eq!(store.pins()[0].url.as_deref(), Some("https://api.test/b2"));
    }

    #[test]
    fn pin_block_index_arithmetic_saturates_without_panicking_or_wrapping() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("state.json");
        let ws = dir.path().join("ws");
        fs::create_dir(&ws).unwrap();
        let canonical_ws = fs::canonicalize(&ws).unwrap();

        fs::write(
            &storage,
            serde_json::to_string(&json!({
                "workspaces": {
                    canonical_ws.to_string_lossy(): {
                        "pins": [
                            {
                                "path": "api.http",
                                "block_index": usize::MAX,
                                "name": "Missing",
                                "method": "GET",
                                "url": "https://api.test/missing"
                            }
                        ]
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let mut store = StateStore::with_storage_path(Some(storage));
        store.open_workspace(&ws).unwrap();
        assert_eq!(store.pins()[0].block_index, usize::MAX);

        assert!(!store.move_down(usize::MAX));
        store.on_blocks_inserted(Path::new("api.http"), 0, 5);
        assert_eq!(store.pins()[0].block_index, usize::MAX);
        store.on_blocks_prepended(Path::new("api.http"), 5);
        assert_eq!(store.pins()[0].block_index, usize::MAX);

        let doc = sample_doc("### Other\nGET https://api.test/other\n");
        let _ = store.reconcile_file(Path::new("api.http"), &doc);
        assert!(store.pins()[0].block_index >= doc.blocks.len());
    }

    fn sample_target(path: &str, name: &str) -> RequestTarget {
        RequestTarget {
            path: PathBuf::from(path),
            block_index: 1,
            line: 10,
            name: name.into(),
            request_id: Some("req_id".into()),
            method: Some("POST".into()),
            url: Some("https://api.test/items".into()),
        }
    }

    #[test]
    fn round_trips_per_workspace_last_env_and_last_request_independently() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("state.json");
        let ws_a = Path::new("/tmp/ws-env-a");
        let ws_b = Path::new("/tmp/ws-env-b");
        let dev = PathBuf::from("env/dev.env");
        let staging = PathBuf::from("env/staging.env");
        let req_a = sample_target("auth/login.http", "Login");
        let req_b = sample_target("orders/list.http", "List orders");
        let doc_a = sample_doc("### A\nGET https://a.test\n");

        // Configure ws_a and ws_b independently.
        let mut store = StateStore::with_storage_path(Some(storage.clone()));
        store.open_workspace(ws_a).unwrap();
        assert!(store.last_env().is_none());
        assert!(store.last_request().is_none());
        assert!(store.set_last_env(Some(dev.clone())));
        assert!(!store.set_last_env(Some(dev.clone())));
        assert!(store.set_last_request(Some(req_a.clone())));
        assert!(!store.set_last_request(Some(req_a.clone())));
        store.flush().unwrap();

        store.open_workspace(ws_b).unwrap();
        assert!(store.last_env().is_none());
        assert!(store.last_request().is_none());
        assert!(store.set_last_env(Some(staging.clone())));
        assert!(store.set_last_request(Some(req_b.clone())));
        store.flush().unwrap();

        // Independent multi-window merge: window 1 edits ws_a's pins, window 2 edits ws_a's last_env.
        let mut win1 = StateStore::with_storage_path(Some(storage.clone()));
        win1.open_workspace(ws_a).unwrap();
        assert_eq!(win1.last_env(), Some(dev.as_path()));
        assert_eq!(win1.last_request(), Some(&req_a));
        assert!(win1.toggle(Path::new("a.http"), 0, &doc_a.blocks[0]));

        let mut win2 = StateStore::with_storage_path(Some(storage.clone()));
        win2.open_workspace(ws_a).unwrap();
        assert!(win2.set_last_env(Some(PathBuf::from("env/local.env"))));
        win2.flush().unwrap();
        win1.flush().unwrap();

        // Reload both workspaces and confirm neither window clobbered the other.
        let mut reloaded = StateStore::with_storage_path(Some(storage.clone()));
        reloaded.open_workspace(ws_a).unwrap();
        assert_eq!(reloaded.pins().len(), 1);
        assert_eq!(reloaded.last_env(), Some(Path::new("env/local.env")));
        assert_eq!(reloaded.last_request(), Some(&req_a));

        reloaded.open_workspace(ws_b).unwrap();
        assert_eq!(reloaded.last_env(), Some(staging.as_path()));
        assert_eq!(reloaded.last_request(), Some(&req_b));

        // Clearing all fields on ws_b prunes its workspace entry from state.json.
        assert!(reloaded.set_last_env(None));
        assert!(reloaded.set_last_request(None));
        reloaded.flush().unwrap();
        let text = fs::read_to_string(&storage).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(
            !parsed["workspaces"]
                .as_object()
                .unwrap()
                .contains_key("/tmp/ws-env-b"),
            "expected empty workspace pruned from workspaces: {text}"
        );
    }

    #[test]
    fn rejects_invalid_last_env_and_last_request_paths() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("state.json");
        let ws = Path::new("/tmp/ws-env-check");

        // Invalid paths are ignored on load; valid pins-only workspace entry loads cleanly.
        for bad in [
            "../env/dev.env",
            "/etc/dev.env",
            "api.http",
            "env/sub/dev.env",
            "env/dev.txt",
        ] {
            fs::write(
                &storage,
                serde_json::to_string(&json!({
                    "workspaces": {
                        "/tmp/ws-env-check": {
                            "pins": [{ "path": "ok.http", "block_index": 0, "name": "Ok" }],
                            "last_env": bad,
                            "last_request": {
                                "path": "../escape.http",
                                "block_index": 0,
                                "name": "Bad"
                            }
                        }
                    }
                }))
                .unwrap(),
            )
            .unwrap();
            let mut loaded = StateStore::with_storage_path(Some(storage.clone()));
            loaded.open_workspace(ws).unwrap();
            assert_eq!(loaded.pins().len(), 1);
            assert_eq!(loaded.last_env(), None, "should reject {bad:?}");
            assert_eq!(loaded.last_request(), None);
        }

        // Invalid paths passed to setters sanitize to None.
        let mut store = StateStore::with_storage_path(None);
        assert!(!store.set_last_env(Some(PathBuf::from("../env/dev.env"))));
        assert!(!store.set_last_env(Some(PathBuf::from("api.http"))));
        assert!(!store.set_last_env(Some(PathBuf::from("env/sub/dev.env"))));
        assert!(!store.set_last_request(Some(sample_target("../escape.http", "Bad"))));
        assert_eq!(store.last_env(), None);
        assert_eq!(store.last_request(), None);
    }

    #[test]
    fn apply_path_mutation_updates_and_clears_last_request() {
        let mut store = StateStore::with_storage_path(None);
        assert!(store.set_last_request(Some(sample_target("auth/login.http", "Login"))));
        store.last_request_dirty = false;

        store.apply_path_mutation(PathMutation::DirRenamed {
            old: Path::new("auth"),
            new: Path::new("security"),
        });
        assert_eq!(
            store.last_request().map(|r| r.path.as_path()),
            Some(Path::new("security/login.http"))
        );
        assert!(store.last_request_dirty);

        store.last_request_dirty = false;
        store.apply_path_mutation(PathMutation::FileRenamed {
            old: Path::new("security/login.http"),
            new: Path::new("security/signin.http"),
        });
        assert_eq!(
            store.last_request().map(|r| r.path.as_path()),
            Some(Path::new("security/signin.http"))
        );
        assert!(store.last_request_dirty);

        store.last_request_dirty = false;
        store.apply_path_mutation(PathMutation::FileDeleted(Path::new("security/signin.http")));
        assert!(store.last_request().is_none());
        assert!(store.last_request_dirty);

        // `last_env` is also rewritten on rename and cleared on invalid rename or delete.
        assert!(store.set_last_env(Some(PathBuf::from("env/dev.env"))));
        store.last_env_dirty = false;
        store.apply_path_mutation(PathMutation::FileRenamed {
            old: Path::new("env/dev.env"),
            new: Path::new("env/prod.env"),
        });
        assert_eq!(store.last_env(), Some(Path::new("env/prod.env")));
        assert!(store.last_env_dirty);

        store.last_env_dirty = false;
        store.apply_path_mutation(PathMutation::FileRenamed {
            old: Path::new("env/prod.env"),
            new: Path::new("other/prod.env"),
        });
        assert_eq!(store.last_env(), None);
        assert!(store.last_env_dirty);

        assert!(store.set_last_env(Some(PathBuf::from("env/staging.env"))));
        store.last_env_dirty = false;
        store.apply_path_mutation(PathMutation::DirDeleted(Path::new("env")));
        assert_eq!(store.last_env(), None);
        assert!(store.last_env_dirty);
    }

    #[test]
    fn open_workspace_preserves_last_env_and_last_request_when_flush_fails() {
        let dir = tempfile::tempdir().unwrap();
        let bad_storage = dir.path().join("state_dir");
        fs::create_dir(&bad_storage).unwrap();

        let ws_a = dir.path().join("ws_a");
        let ws_b = dir.path().join("ws_b");
        fs::create_dir(&ws_a).unwrap();
        fs::create_dir(&ws_b).unwrap();

        let req = sample_target("api.http", "Ping");
        let mut store = StateStore::with_storage_path(Some(bad_storage));
        store.workspace_root = Some(fs::canonicalize(&ws_a).unwrap());
        assert!(store.set_last_env(Some(PathBuf::from("env/dev.env"))));
        assert!(store.set_last_request(Some(req.clone())));
        assert!(store.last_env_dirty);
        assert!(store.last_request_dirty);

        assert!(store.open_workspace(&ws_b).is_err());
        assert_eq!(store.last_env(), Some(Path::new("env/dev.env")));
        assert_eq!(store.last_request(), Some(&req));
        assert!(store.last_env_dirty);
        assert!(store.last_request_dirty);
    }
}
