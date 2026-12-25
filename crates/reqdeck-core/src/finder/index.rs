use crate::{
    editor::SyntaxKind,
    fs_safe::{self, FileStamp, MAX_TEXT_FILE_BYTES},
    parser, strip_utf8_bom,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

/// A single `###` request block extracted from a workspace `.http` file for quick-finder search.
///
/// Always stores the raw, unexpanded URL from the `.http` source so `env/*.env` or process
/// environment secrets can never leak into search results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedRequest {
    pub path: PathBuf,
    pub posix_path: String,
    pub block_index: usize,
    pub line: usize,
    pub name: String,
    pub request_id: Option<String>,
    pub method: Option<String>,
    pub url: Option<String>,
}

struct IndexedFile {
    stamp: FileStamp,
    requests: Vec<IndexedRequest>,
}

struct ActiveBufferCache {
    path: PathBuf,
    revision: u64,
    requests: Vec<IndexedRequest>,
}

/// Snapshot produced by [`RequestIndex::sync`] for one quick-finder open.
#[derive(Clone, Debug, Default)]
pub struct RequestIndexSnapshot {
    pub requests: Vec<IndexedRequest>,
    pub http_request_counts: HashMap<PathBuf, usize>,
    pub skipped_files: usize,
}

/// In-memory, mtime/size-cached index of `###` requests across all `.http` files in a workspace.
///
/// Never persisted to disk; clear via [`RequestIndex::clear`] on workspace switch.
#[derive(Default)]
pub struct RequestIndex {
    disk_files: HashMap<PathBuf, IndexedFile>,
    active_cache: Option<ActiveBufferCache>,
}

impl RequestIndex {
    pub fn clear(&mut self) {
        self.disk_files.clear();
        self.active_cache = None;
    }

    /// Synchronize the index against the current workspace `files` list and optional live
    /// `active_buffer` `(path, revision, text)`.
    ///
    /// - Only `.http` files are parsed.
    /// - If `active_buffer` is an `.http` file present in `files`, its live text is parsed
    ///   (cached by revision) so unsaved edits are immediately searchable without mutating the
    ///   disk cache.
    /// - Other `.http` files are read via [`fs_safe::read_workspace_utf8_if_changed`] (enforcing
    ///   the 8 MiB cap and no-symlink rules); unreadable/oversized/non-UTF-8 files are skipped
    ///   and tallied in [`RequestIndexSnapshot::skipped_files`].
    pub fn sync(
        &mut self,
        root: &Path,
        files: &[PathBuf],
        active_buffer: Option<(&Path, u64, &str)>,
    ) -> RequestIndexSnapshot {
        let http_files: Vec<&PathBuf> = files
            .iter()
            .filter(|path| SyntaxKind::for_path(path) == SyntaxKind::Http)
            .collect();
        let present: HashSet<&Path> = http_files.iter().map(|p| p.as_path()).collect();
        self.disk_files
            .retain(|path, _| present.contains(path.as_path()));

        let mut snapshot = RequestIndexSnapshot::default();

        // Update or clear the active-buffer cache.
        let active_http = active_buffer.filter(|(path, _, _)| {
            SyntaxKind::for_path(path) == SyntaxKind::Http && present.contains(*path)
        });
        if let Some((buf_path, rev, text)) = active_http {
            let needs_parse = self
                .active_cache
                .as_ref()
                .is_none_or(|cache| cache.path != buf_path || cache.revision != rev);
            if needs_parse {
                let posix_path = fs_safe::format_posix_path(buf_path);
                let requests = extract_requests(buf_path, &posix_path, text);
                self.active_cache = Some(ActiveBufferCache {
                    path: buf_path.to_path_buf(),
                    revision: rev,
                    requests,
                });
            }
        } else {
            self.active_cache = None;
        }

        for path in http_files {
            if let Some(cache) = &self.active_cache
                && cache.path == *path
            {
                snapshot
                    .http_request_counts
                    .insert(path.clone(), cache.requests.len());
                snapshot.requests.extend(cache.requests.iter().cloned());
                continue;
            }

            let posix_path = fs_safe::format_posix_path(path);
            let cached_stamp = self.disk_files.get(path).map(|entry| entry.stamp);
            match fs_safe::read_workspace_utf8_if_changed(
                root,
                path,
                cached_stamp,
                MAX_TEXT_FILE_BYTES,
                &posix_path,
                "8 MiB text file limit",
            ) {
                Ok(Some((stamp, text))) => {
                    let requests = extract_requests(path, &posix_path, &text);
                    snapshot
                        .http_request_counts
                        .insert(path.clone(), requests.len());
                    snapshot.requests.extend(requests.iter().cloned());
                    self.disk_files
                        .insert(path.clone(), IndexedFile { stamp, requests });
                }
                Ok(None) => {
                    if let Some(entry) = self.disk_files.get(path) {
                        snapshot
                            .http_request_counts
                            .insert(path.clone(), entry.requests.len());
                        snapshot.requests.extend(entry.requests.iter().cloned());
                    }
                }
                Err(_) => {
                    self.disk_files.remove(path);
                    snapshot.skipped_files += 1;
                }
            }
        }

        snapshot
    }
}

fn extract_requests(path: &Path, posix_path: &str, text: &str) -> Vec<IndexedRequest> {
    let doc = parser::parse_document(strip_utf8_bom(text));
    doc.blocks
        .into_iter()
        .enumerate()
        .map(|(block_index, block)| {
            let (method, url) = match block.request {
                Ok(req) => (Some(req.method), Some(req.url)),
                Err(_) => (None, None),
            };
            IndexedRequest {
                path: path.to_path_buf(),
                posix_path: posix_path.to_owned(),
                block_index,
                line: block.lines.start,
                name: block.name,
                request_id: block.request_id,
                method,
                url,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn indexes_nested_http_files_with_names_methods_urls_bom_and_malformed_blocks() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("api")).unwrap();
        fs::write(
            dir.path().join("api/users.http"),
            "\u{feff}### List users\r\n# @name listUsers\r\nGET {{baseUrl}}/users\r\n\r\n### Broken\r\nGET\r\n",
        )
        .unwrap();
        fs::write(dir.path().join("notes.md"), "# not http\n").unwrap();

        let files = vec![PathBuf::from("api/users.http"), PathBuf::from("notes.md")];
        let mut index = RequestIndex::default();
        let snap = index.sync(dir.path(), &files, None);

        assert_eq!(snap.skipped_files, 0);
        assert_eq!(
            snap.http_request_counts.get(Path::new("api/users.http")),
            Some(&2)
        );
        assert!(!snap.http_request_counts.contains_key(Path::new("notes.md")));
        assert_eq!(snap.requests.len(), 2);

        let first = &snap.requests[0];
        assert_eq!(first.posix_path, "api/users.http");
        assert_eq!(first.block_index, 0);
        assert_eq!(first.line, 0);
        assert_eq!(first.name, "List users");
        assert_eq!(first.request_id.as_deref(), Some("listUsers"));
        assert_eq!(first.method.as_deref(), Some("GET"));
        assert_eq!(first.url.as_deref(), Some("{{baseUrl}}/users"));

        let broken = &snap.requests[1];
        assert_eq!(broken.block_index, 1);
        assert_eq!(broken.name, "Broken");
        assert_eq!(broken.method, None);
        assert_eq!(broken.url, None);
    }

    #[test]
    fn unsaved_active_buffer_overrides_disk_and_updates_by_revision() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("auth.http"),
            "### Disk login\nPOST https://example.test/login\n",
        )
        .unwrap();
        let files = vec![PathBuf::from("auth.http")];
        let mut index = RequestIndex::default();

        // Revision 1: unsaved edit adds a second request.
        let live_v1 = "### Live login\nPOST https://example.test/v2/login\n\n### Refresh\nPOST https://example.test/refresh\n";
        let snap1 = index.sync(
            dir.path(),
            &files,
            Some((Path::new("auth.http"), 1, live_v1)),
        );
        assert_eq!(snap1.requests.len(), 2);
        assert_eq!(snap1.requests[0].name, "Live login");
        assert_eq!(snap1.requests[1].name, "Refresh");

        // Revision 2: renamed request updates immediately.
        let live_v2 = "### Updated login\nPOST https://example.test/v3/login\n";
        let snap2 = index.sync(
            dir.path(),
            &files,
            Some((Path::new("auth.http"), 2, live_v2)),
        );
        assert_eq!(snap2.requests.len(), 1);
        assert_eq!(snap2.requests[0].name, "Updated login");

        // Closing/switching away falls back to disk contents (disk cache wasn't polluted).
        let snap_disk = index.sync(dir.path(), &files, None);
        assert_eq!(snap_disk.requests.len(), 1);
        assert_eq!(snap_disk.requests[0].name, "Disk login");
    }

    #[test]
    fn skips_invalid_utf8_oversized_and_symlink_files_gracefully() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("good.http"), "### OK\nGET https://x.test\n").unwrap();
        fs::write(dir.path().join("bad_utf8.http"), [0xff, 0xfe, 0xfd]).unwrap();

        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut files = vec![PathBuf::from("good.http"), PathBuf::from("bad_utf8.http")];
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut expected_skipped = 1usize;

        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            fs::write(
                outside.path().join("secret.http"),
                "### Leak\nGET https://x\n",
            )
            .unwrap();
            std::os::unix::fs::symlink(
                outside.path().join("secret.http"),
                dir.path().join("link.http"),
            )
            .unwrap();
            files.push(PathBuf::from("link.http"));
            expected_skipped += 1;
        }

        let mut index = RequestIndex::default();
        let snap = index.sync(dir.path(), &files, None);
        assert_eq!(snap.requests.len(), 1);
        assert_eq!(snap.requests[0].name, "OK");
        assert_eq!(snap.skipped_files, expected_skipped);
    }

    #[test]
    fn prunes_deleted_files_and_refreshes_modified_files() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.http"), "### One\nGET https://a.test\n").unwrap();
        fs::write(dir.path().join("b.http"), "### Two\nGET https://b.test\n").unwrap();
        let mut index = RequestIndex::default();

        let snap1 = index.sync(
            dir.path(),
            &[PathBuf::from("a.http"), PathBuf::from("b.http")],
            None,
        );
        assert_eq!(snap1.requests.len(), 2);

        // Modify a.http with a different length so stamp always changes regardless of mtime granularity.
        fs::write(
            dir.path().join("a.http"),
            "### One updated\nPOST https://a.test/updated\n",
        )
        .unwrap();
        let snap2 = index.sync(dir.path(), &[PathBuf::from("a.http")], None);
        assert_eq!(snap2.requests.len(), 1);
        assert_eq!(snap2.requests[0].name, "One updated");
        assert_eq!(snap2.requests[0].method.as_deref(), Some("POST"));
        assert!(!index.disk_files.contains_key(Path::new("b.http")));
    }
}
