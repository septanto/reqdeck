use crate::cards::BlockId;
use posterman_core::{
    parser::RequestBlock,
    response::ResponseState,
    response_ref::{MAX_CACHE_ENTRIES, MAX_CACHE_TOTAL_BYTES},
};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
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
                        .map_or(0, posterman_core::response::PreparedBody::approx_bytes)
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

    /// Take the cached state for `identity`. An entry whose signature no longer matches
    /// the block is dropped instead of being shown for a request that has changed.
    pub fn take(&mut self, identity: &RequestIdentity) -> Option<ResponseState> {
        let entry = self.detach(&identity.key)?;
        (entry.signature == identity.signature).then_some(entry.state)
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

    pub fn rename_file(&mut self, old_path: &Path, new_path: &Path) {
        self.rekey(
            |path| path == old_path,
            |path| {
                let _ = path;
                new_path.to_path_buf()
            },
        );
    }

    pub fn remove_file(&mut self, path: &Path) {
        self.remove_paths(|candidate| candidate == path);
    }

    pub fn rename_dir(&mut self, old_dir: &Path, new_dir: &Path) {
        self.rekey(
            |path| path.starts_with(old_dir),
            |path| match path.strip_prefix(old_dir) {
                Ok(rest) => new_dir.join(rest),
                Err(_) => path.to_path_buf(),
            },
        );
    }

    pub fn remove_dir(&mut self, dir: &Path) {
        self.remove_paths(|candidate| candidate.starts_with(dir));
    }

    fn remove_paths(&mut self, matches: impl Fn(&Path) -> bool) {
        let keys: Vec<ResponseKey> = self
            .entries
            .keys()
            .filter(|key| matches(&key.path))
            .cloned()
            .collect();
        for key in keys {
            self.detach(&key);
        }
    }

    fn rekey(&mut self, matches: impl Fn(&Path) -> bool, new_path: impl Fn(&Path) -> PathBuf) {
        let keys: Vec<ResponseKey> = self
            .entries
            .keys()
            .filter(|key| matches(&key.path))
            .cloned()
            .collect();
        for old in keys {
            let Some(entry) = self.detach(&old) else {
                continue;
            };
            let new = ResponseKey {
                path: new_path(&old.path),
                block: old.block.clone(),
            };
            self.detach(&new);
            self.attach(new, entry);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use posterman_core::http::HttpResponse;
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
        state.finish(Ok(HttpResponse {
            status: 200,
            reason: "OK".into(),
            url: "http://localhost".into(),
            elapsed: Duration::ZERO,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
            pretty_json: None,
            json_tree: None,
            format: posterman_core::response_format::ResponseFormat::Plain,
            prepared: None,
            oauth2_token: None,
        }));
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
        let mut cache = PanelResponseCache::default();
        cache.insert(identity("auth/login.http", "t", "GET /a"), state("a"));
        cache.insert(identity("users.http", "u", "GET /u"), state("u"));

        cache.rename_file(Path::new("auth/login.http"), Path::new("auth/token.http"));
        assert!(
            cache
                .take(&identity("auth/token.http", "t", "GET /a"))
                .is_some()
        );

        cache.insert(identity("auth/token.http", "t", "GET /a"), state("a"));
        cache.rename_dir(Path::new("auth"), Path::new("identity"));
        assert!(
            cache
                .take(&identity("identity/token.http", "t", "GET /a"))
                .is_some()
        );

        cache.insert(identity("identity/token.http", "t", "GET /a"), state("a"));
        cache.remove_dir(Path::new("identity"));
        assert!(
            cache
                .take(&identity("identity/token.http", "t", "GET /a"))
                .is_none()
        );
        assert!(cache.take(&identity("users.http", "u", "GET /u")).is_some());

        cache.insert(identity("users.http", "u", "GET /u"), state("u"));
        cache.remove_file(Path::new("users.http"));
        assert!(cache.is_empty());
    }
}
