use crate::cards::BlockId;
use reqdeck_core::{
    fs_safe::PathMutation,
    parser::RequestBlock,
    response::ResponseState,
    response_ref::{MAX_CACHE_ENTRIES, MAX_CACHE_TOTAL_BYTES},
};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
};

/// Identity of a single request block inside a file.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum BlockKey {
    /// `# @name <id>` requests keep their identity across edits and reordering.
    Named(String),
    /// Unnamed blocks use the card layer's stable runtime block id.
    Position(BlockId),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct ResponseKey {
    pub path: PathBuf,
    pub block: BlockKey,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RequestIdentity {
    pub key: ResponseKey,
    pub signature: String,
}

pub(super) fn block_signature(block: &RequestBlock) -> String {
    match &block.request {
        Ok(request) => format!("{} {}", request.method, request.url),
        Err(error) => format!("!{error}"),
    }
}

struct Entry {
    state: ResponseState,
    signature: String,
    bytes: usize,
}

/// Bounded in-memory cache of response panel states, oldest entry evicted first.
#[derive(Default)]
pub(super) struct PanelResponseCache {
    entries: HashMap<ResponseKey, Entry>,
    order: VecDeque<ResponseKey>,
    total_bytes: usize,
}

impl PanelResponseCache {
    fn state_bytes(state: &ResponseState) -> usize {
        state.body_text.len()
            + state.response.as_ref().map_or(0, |response| {
                response.body.len()
                    + response.pretty_json.as_ref().map_or(0, String::len)
                    + response
                        .json_tree
                        .as_ref()
                        .map_or(0, |tree| tree.approx_bytes())
                    + response
                        .prepared
                        .as_ref()
                        .map_or(0, reqdeck_core::response::PreparedBody::approx_bytes)
            })
            + state
                .script_report
                .as_ref()
                .map_or(0, |report| report.approx_bytes())
    }

    fn detach(&mut self, key: &ResponseKey) -> Option<Entry> {
        let entry = self.entries.remove(key)?;
        self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
        self.order.retain(|existing| existing != key);
        Some(entry)
    }

    fn attach(&mut self, key: ResponseKey, entry: Entry) {
        self.total_bytes = self.total_bytes.saturating_add(entry.bytes);
        self.order.push_back(key.clone());
        self.entries.insert(key, entry);
    }

    /// Store `state` for `identity`, replacing any previous entry and evicting the oldest
    /// entries until both the entry count and total size caps are satisfied.
    pub fn insert(&mut self, identity: RequestIdentity, state: ResponseState) {
        self.detach(&identity.key);
        let bytes = Self::state_bytes(&state);
        if bytes > MAX_CACHE_TOTAL_BYTES {
            return;
        }
        while self.entries.len() >= MAX_CACHE_ENTRIES
            || self.total_bytes.saturating_add(bytes) > MAX_CACHE_TOTAL_BYTES
        {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            }
        }
        self.attach(
            identity.key,
            Entry {
                state,
                signature: identity.signature,
                bytes,
            },
        );
    }

    /// Cached state for `identity`, left in place. `None` when the block's signature changed.
    pub fn get(&self, identity: &RequestIdentity) -> Option<&ResponseState> {
        self.entries
            .get(&identity.key)
            .filter(|entry| entry.signature == identity.signature)
            .map(|entry| &entry.state)
    }

    /// Take the cached state for `identity`. An entry whose signature no longer matches
    /// the block is dropped instead of being shown for a request that has changed.
    pub fn take(&mut self, identity: &RequestIdentity) -> Option<ResponseState> {
        let entry = self.detach(&identity.key)?;
        (entry.signature == identity.signature).then_some(entry.state)
    }

    pub fn rename_key(&mut self, old: &ResponseKey, new: ResponseKey) {
        if let Some(mut entry) = self.detach(old) {
            if let (BlockKey::Named(old_id), BlockKey::Named(new_id)) = (&old.block, &new.block)
                && entry.state.cached_as.as_deref() == Some(old_id.as_str())
            {
                entry.state.cached_as = Some(new_id.clone());
            }
            self.detach(&new);
            self.attach(new, entry);
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.total_bytes = 0;
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn apply_path_mutation(&mut self, mutation: PathMutation<'_>) {
        if mutation.is_noop() {
            return;
        }
        let keys: Vec<ResponseKey> = self
            .entries
            .keys()
            .filter(|key| mutation.affects(&key.path))
            .cloned()
            .collect();
        for old in keys {
            let Some(entry) = self.detach(&old) else {
                continue;
            };
            if let Some(new_path) = mutation.rewrite(&old.path) {
                let new = ResponseKey {
                    path: new_path,
                    block: old.block,
                };
                self.detach(&new);
                self.attach(new, entry);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqdeck_core::http::HttpResponse;
    use std::time::Duration;

    fn identity(path: &str, name: &str, signature: &str) -> RequestIdentity {
        RequestIdentity {
            key: ResponseKey {
                path: PathBuf::from(path),
                block: BlockKey::Named(name.to_owned()),
            },
            signature: signature.to_owned(),
        }
    }

    fn state(body: &str) -> ResponseState {
        let mut state = ResponseState::default();
        state.begin("origin".into());
        state.finish_with_script(
            Ok(HttpResponse {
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
            }),
            None,
        );
        state
    }

    #[test]
    fn takes_only_entries_whose_signature_still_matches() {
        let mut cache = PanelResponseCache::default();
        cache.insert(identity("a.http", "one", "GET /a"), state("first"));
        assert_eq!(
            cache
                .take(&identity("a.http", "one", "GET /a"))
                .unwrap()
                .body_text,
            "first"
        );
        assert!(cache.is_empty());

        cache.insert(identity("a.http", "one", "GET /a"), state("first"));
        assert!(cache.take(&identity("a.http", "one", "GET /b")).is_none());
        assert!(cache.is_empty());
    }

    #[test]
    fn evicts_oldest_entries_beyond_the_entry_cap() {
        let mut cache = PanelResponseCache::default();
        for index in 0..(MAX_CACHE_ENTRIES + 4) {
            cache.insert(
                identity("a.http", &format!("req{index}"), "GET /a"),
                state("body"),
            );
        }
        assert_eq!(cache.len(), MAX_CACHE_ENTRIES);
        assert!(cache.take(&identity("a.http", "req0", "GET /a")).is_none());
        assert!(
            cache
                .take(&identity(
                    "a.http",
                    &format!("req{}", MAX_CACHE_ENTRIES + 3),
                    "GET /a"
                ))
                .is_some()
        );
    }

    #[test]
    fn renames_and_removals_follow_file_and_dir_mutations() {
        use std::path::Path;

        let mut cache = PanelResponseCache::default();
        cache.insert(identity("auth/login.http", "t", "GET /a"), state("a"));
        cache.insert(identity("users.http", "u", "GET /u"), state("u"));

        cache.apply_path_mutation(PathMutation::FileRenamed {
            old: Path::new("auth/login.http"),
            new: Path::new("auth/token.http"),
        });
        assert!(
            cache
                .take(&identity("auth/token.http", "t", "GET /a"))
                .is_some()
        );

        cache.insert(identity("auth/token.http", "t", "GET /a"), state("a"));
        cache.apply_path_mutation(PathMutation::DirRenamed {
            old: Path::new("auth"),
            new: Path::new("identity"),
        });
        assert!(
            cache
                .take(&identity("identity/token.http", "t", "GET /a"))
                .is_some()
        );

        cache.insert(identity("identity/token.http", "t", "GET /a"), state("a"));
        cache.apply_path_mutation(PathMutation::DirDeleted(Path::new("identity")));
        assert!(
            cache
                .take(&identity("identity/token.http", "t", "GET /a"))
                .is_none()
        );
        assert!(cache.take(&identity("users.http", "u", "GET /u")).is_some());

        cache.insert(identity("users.http", "u", "GET /u"), state("u"));
        cache.apply_path_mutation(PathMutation::FileDeleted(Path::new("users.http")));
        assert!(cache.is_empty());
    }

    mod props {
        use super::*;
        use proptest::prelude::*;
        use std::path::Path;

        const PATHS: &[&str] = &[
            "auth/login.http",
            "auth/refresh.http",
            "users/list.http",
            "health.http",
        ];
        // 4 paths * 10 names = 40 distinct keys (> MAX_CACHE_ENTRIES = 32), exercising eviction.
        const NAMES: &[&str] = &["r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9"];
        const SIGS: &[&str] = &["GET /a", "POST /b", "DELETE /c"];

        #[derive(Clone, Debug)]
        enum CacheOp {
            Insert {
                path_idx: usize,
                name_idx: usize,
                sig_idx: usize,
                body_len: usize,
            },
            Take {
                path_idx: usize,
                name_idx: usize,
                sig_idx: usize,
            },
            RenameFile,
            RenameDir,
            DeleteFile,
            DeleteDir,
            Clear,
        }

        fn op_strategy() -> impl Strategy<Value = CacheOp> {
            prop_oneof![
                (
                    0usize..PATHS.len(),
                    0usize..NAMES.len(),
                    0usize..SIGS.len(),
                    0usize..64
                )
                    .prop_map(|(path_idx, name_idx, sig_idx, body_len)| {
                        CacheOp::Insert {
                            path_idx,
                            name_idx,
                            sig_idx,
                            body_len,
                        }
                    }),
                (0usize..PATHS.len(), 0usize..NAMES.len(), 0usize..SIGS.len()).prop_map(
                    |(path_idx, name_idx, sig_idx)| CacheOp::Take {
                        path_idx,
                        name_idx,
                        sig_idx,
                    }
                ),
                Just(CacheOp::RenameFile),
                Just(CacheOp::RenameDir),
                Just(CacheOp::DeleteFile),
                Just(CacheOp::DeleteDir),
                Just(CacheOp::Clear),
            ]
        }

        proptest! {
            #[test]
            fn panel_response_cache_invariants_hold_under_arbitrary_operations(
                ops in prop::collection::vec(op_strategy(), 1..90),
            ) {
                let mut cache = PanelResponseCache::default();

                for op in ops {
                    match op {
                        CacheOp::Insert { path_idx, name_idx, sig_idx, body_len } => {
                            let id = identity(PATHS[path_idx], NAMES[name_idx], SIGS[sig_idx]);
                            let body = "x".repeat(body_len);
                            cache.insert(id, state(&body));
                        }
                        CacheOp::Take { path_idx, name_idx, sig_idx } => {
                            let id = identity(PATHS[path_idx], NAMES[name_idx], SIGS[sig_idx]);
                            let prev_sig = cache.entries.get(&id.key).map(|e| e.signature.clone());
                            let taken = cache.take(&id);
                            match prev_sig {
                                Some(sig) if sig == id.signature => prop_assert!(taken.is_some()),
                                _ => prop_assert!(taken.is_none()),
                            }
                            prop_assert!(!cache.entries.contains_key(&id.key));
                        }
                        CacheOp::RenameFile => {
                            cache.apply_path_mutation(PathMutation::FileRenamed {
                                old: Path::new("auth/login.http"),
                                new: Path::new("auth/token.http"),
                            });
                            prop_assert!(cache.entries.keys().all(|k| k.path != Path::new("auth/login.http")));
                        }
                        CacheOp::RenameDir => {
                            cache.apply_path_mutation(PathMutation::DirRenamed {
                                old: Path::new("auth"),
                                new: Path::new("identity"),
                            });
                            prop_assert!(cache.entries.keys().all(|k| !k.path.starts_with("auth")));
                        }
                        CacheOp::DeleteFile => {
                            cache.apply_path_mutation(PathMutation::FileDeleted(Path::new("health.http")));
                            prop_assert!(cache.entries.keys().all(|k| k.path != Path::new("health.http")));
                        }
                        CacheOp::DeleteDir => {
                            cache.apply_path_mutation(PathMutation::DirDeleted(Path::new("auth")));
                            prop_assert!(cache.entries.keys().all(|k| !k.path.starts_with("auth")));
                        }
                        CacheOp::Clear => {
                            cache.clear();
                            prop_assert!(cache.is_empty());
                        }
                    }

                    // Structural & budget invariants must hold after every single operation.
                    prop_assert_eq!(cache.entries.len(), cache.order.len());
                    prop_assert!(cache.entries.len() <= MAX_CACHE_ENTRIES);
                    let actual_bytes: usize = cache.entries.values().map(|e| e.bytes).sum();
                    prop_assert_eq!(cache.total_bytes, actual_bytes);
                    prop_assert!(cache.total_bytes <= MAX_CACHE_TOTAL_BYTES);
                    for key in &cache.order {
                        prop_assert!(cache.entries.contains_key(key));
                    }
                }
            }
        }
    }
}
