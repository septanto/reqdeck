use crate::{fs_safe::PathMutation, http::HttpResponse};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
};

pub const MAX_CACHE_ENTRIES: usize = 32;
pub const MAX_CACHE_TOTAL_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_EXTRACTED_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl CachedResponse {
    pub fn from_http(response: &HttpResponse) -> Self {
        Self {
            status: response.status,
            headers: response.headers.clone(),
            body: response.body.clone(),
        }
    }
}

/// Bounded in-memory cache of the latest HTTP response per `(file, @name)` request.
/// Never persisted to disk.
#[derive(Clone, Debug, Default)]
pub struct ResponseCache {
    entries: BTreeMap<PathBuf, BTreeMap<String, Arc<CachedResponse>>>,
    count: usize,
    pub(super) order: VecDeque<(PathBuf, String)>,
    pub(super) total_bytes: usize,
    revision: u64,
    keys_snapshot: Arc<BTreeSet<(PathBuf, String)>>,
}

impl ResponseCache {
    fn sync_snapshot(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        let mut keys = BTreeSet::new();
        for (path, by_id) in &self.entries {
            for id in by_id.keys() {
                keys.insert((path.clone(), id.clone()));
            }
        }
        self.keys_snapshot = Arc::new(keys);
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn keys_arc(&self) -> Arc<BTreeSet<(PathBuf, String)>> {
        Arc::clone(&self.keys_snapshot)
    }

    fn remove_entry(&mut self, file: &Path, request_id: &str) -> Option<Arc<CachedResponse>> {
        let by_id = self.entries.get_mut(file)?;
        let removed = by_id.remove(request_id)?;
        if by_id.is_empty() {
            self.entries.remove(file);
        }
        self.count = self.count.saturating_sub(1);
        self.total_bytes = self.total_bytes.saturating_sub(removed.body.len());
        Some(removed)
    }

    pub fn insert(&mut self, file: PathBuf, request_id: String, response: CachedResponse) {
        self.insert_arc(file, request_id, Arc::new(response));
    }

    fn insert_arc(&mut self, file: PathBuf, request_id: String, response: Arc<CachedResponse>) {
        let body_len = response.body.len();
        let removed_old = if self.remove_entry(&file, &request_id).is_some() {
            self.order.retain(|(existing_file, existing_id)| {
                !(existing_file == &file && existing_id == &request_id)
            });
            true
        } else {
            false
        };
        if body_len > MAX_CACHE_TOTAL_BYTES {
            if removed_old {
                self.sync_snapshot();
            }
            return;
        }
        while self.count >= MAX_CACHE_ENTRIES
            || self.total_bytes.saturating_add(body_len) > MAX_CACHE_TOTAL_BYTES
        {
            let Some((oldest_file, oldest_id)) = self.order.pop_front() else {
                break;
            };
            self.remove_entry(&oldest_file, &oldest_id);
        }
        self.total_bytes = self.total_bytes.saturating_add(body_len);
        self.count += 1;
        self.order.push_back((file.clone(), request_id.clone()));
        self.entries
            .entry(file)
            .or_default()
            .insert(request_id, response);
        self.sync_snapshot();
    }

    pub fn get(&self, file: &Path, request_id: &str) -> Option<&CachedResponse> {
        self.entries.get(file)?.get(request_id).map(Arc::as_ref)
    }

    pub fn contains(&self, file: &Path, request_id: &str) -> bool {
        self.get(file, request_id).is_some()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Path, &str, &CachedResponse)> {
        self.entries.iter().flat_map(|(path, by_id)| {
            by_id
                .iter()
                .map(move |(id, response)| (path.as_path(), id.as_str(), response.as_ref()))
        })
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn remove(&mut self, file: &Path, request_id: &str) -> bool {
        if self.remove_entry(file, request_id).is_some() {
            self.order.retain(|(existing_file, existing_id)| {
                !(existing_file == file && existing_id == request_id)
            });
            self.sync_snapshot();
            true
        } else {
            false
        }
    }

    /// Move the response of `old` to `new`, replacing any response `new` already has.
    pub fn rename_id(&mut self, file: &Path, old: &str, new: &str) {
        if old == new {
            return;
        }
        let Some(response) = self.remove_entry(file, old) else {
            return;
        };
        self.order
            .retain(|(existing_file, existing_id)| !(existing_file == file && existing_id == old));
        self.insert_arc(file.to_path_buf(), new.to_owned(), response);
    }

    pub fn clear(&mut self) {
        if self.count > 0 {
            self.entries.clear();
            self.count = 0;
            self.order.clear();
            self.total_bytes = 0;
            self.sync_snapshot();
        }
    }

    pub fn apply_path_mutation(&mut self, mutation: PathMutation<'_>) {
        if mutation.is_noop() {
            return;
        }
        let matching_files: Vec<PathBuf> = self
            .entries
            .keys()
            .filter(|path| mutation.affects(path))
            .cloned()
            .collect();
        if matching_files.is_empty() {
            return;
        }
        match mutation {
            PathMutation::FileDeleted(_) | PathMutation::DirDeleted(_) => {
                for file in matching_files {
                    if let Some(by_id) = self.entries.remove(&file) {
                        for (_, removed) in by_id {
                            self.count = self.count.saturating_sub(1);
                            self.total_bytes = self.total_bytes.saturating_sub(removed.body.len());
                        }
                    }
                }
                self.order
                    .retain(|(path, _)| !mutation.matches_deleted(path));
            }
            PathMutation::FileRenamed { .. } | PathMutation::DirRenamed { .. } => {
                let mut displaced_keys = BTreeSet::new();
                for old_file in matching_files {
                    let Some(new_file) = mutation.rewrite(&old_file) else {
                        continue;
                    };
                    let Some(by_id) = self.entries.remove(&old_file) else {
                        continue;
                    };
                    let target = self.entries.entry(new_file.clone()).or_default();
                    for (id, value) in by_id {
                        if let Some(displaced) = target.insert(id.clone(), value) {
                            self.count = self.count.saturating_sub(1);
                            self.total_bytes =
                                self.total_bytes.saturating_sub(displaced.body.len());
                            displaced_keys.insert((new_file.clone(), id));
                        }
                    }
                }
                if !displaced_keys.is_empty() {
                    self.order.retain(|item| !displaced_keys.contains(item));
                }
                for (path, _) in &mut self.order {
                    if let Some(next) = mutation.rewrite(path) {
                        *path = next;
                    }
                }
            }
        }
        self.sync_snapshot();
    }
}
