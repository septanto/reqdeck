use anyhow::{Context, Result};
use ignore::WalkBuilder;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub is_directory: bool,
    pub children: Vec<Entry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FileTypeFilter {
    #[default]
    All,
    Http,
    Env,
    Js,
}

impl FileTypeFilter {
    pub fn matches(self, path: &Path) -> bool {
        match self {
            Self::All => true,
            Self::Http => {
                crate::editor::SyntaxKind::for_path(path) == crate::editor::SyntaxKind::Http
            }
            Self::Env => {
                crate::editor::SyntaxKind::for_path(path) == crate::editor::SyntaxKind::Env
            }
            Self::Js => crate::editor::SyntaxKind::for_path(path) == crate::editor::SyntaxKind::Js,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FileTypeCounts {
    pub total: usize,
    pub http: usize,
    pub env: usize,
    pub js: usize,
}

pub fn count_file_types(entries: &[Entry]) -> FileTypeCounts {
    let mut counts = FileTypeCounts::default();
    collect_file_type_counts(entries, &mut counts);
    counts
}

fn collect_file_type_counts(entries: &[Entry], counts: &mut FileTypeCounts) {
    for entry in entries {
        if entry.is_directory {
            collect_file_type_counts(&entry.children, counts);
        } else {
            counts.total += 1;
            match crate::editor::SyntaxKind::for_path(&entry.path) {
                crate::editor::SyntaxKind::Http => counts.http += 1,
                crate::editor::SyntaxKind::Env => counts.env += 1,
                crate::editor::SyntaxKind::Js => counts.js += 1,
                crate::editor::SyntaxKind::Plain => {}
            }
        }
    }
}

/// Filter a workspace tree to files matching `filter`, pruning directories with no matching descendants.
pub fn filter_tree_by_type(entries: &[Entry], filter: FileTypeFilter) -> Vec<Entry> {
    if filter == FileTypeFilter::All {
        return entries.to_vec();
    }
    let mut out = Vec::new();
    for entry in entries {
        if entry.is_directory {
            let children = filter_tree_by_type(&entry.children, filter);
            if !children.is_empty() {
                out.push(Entry {
                    path: entry.path.clone(),
                    is_directory: true,
                    children,
                });
            }
        } else if filter.matches(&entry.path) {
            out.push(entry.clone());
        }
    }
    out
}

pub fn file_paths(entries: &[Entry]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    collect_file_paths(entries, &mut paths);
    paths.sort();
    paths
}

fn collect_file_paths(entries: &[Entry], out: &mut Vec<PathBuf>) {
    for entry in entries {
        if entry.is_directory {
            collect_file_paths(&entry.children, out);
        } else {
            out.push(entry.path.clone());
        }
    }
}

pub fn directory_paths(entries: &[Entry]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    collect_directory_paths(entries, &mut paths);
    paths
}

fn collect_directory_paths(entries: &[Entry], out: &mut Vec<PathBuf>) {
    for entry in entries {
        if entry.is_directory {
            out.push(entry.path.clone());
            collect_directory_paths(&entry.children, out);
        }
    }
}

/// Filter a workspace tree by a case-insensitive substring query against relative paths.
pub fn filter_tree(entries: &[Entry], query: &str) -> Vec<Entry> {
    let needle = query.trim().replace('\\', "/").to_lowercase();
    if needle.is_empty() {
        return entries.to_vec();
    }
    filter_entries(entries, &needle)
}

fn filter_entries(entries: &[Entry], needle: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    for entry in entries {
        let path_matches = entry_matches(entry, needle);
        if entry.is_directory {
            if path_matches {
                out.push(entry.clone());
            } else {
                let children = filter_entries(&entry.children, needle);
                if !children.is_empty() {
                    out.push(Entry {
                        path: entry.path.clone(),
                        is_directory: true,
                        children,
                    });
                }
            }
        } else if path_matches {
            out.push(entry.clone());
        }
    }
    out
}

fn entry_matches(entry: &Entry, needle: &str) -> bool {
    let path = entry
        .path
        .to_string_lossy()
        .replace('\\', "/")
        .to_lowercase();
    let has_http_ext = !entry.is_directory
        && entry
            .path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("http"));
    let keep_http_ext = needle.contains('.');
    let candidate = if has_http_ext && !keep_http_ext {
        path.strip_suffix(".http").unwrap_or(&path)
    } else {
        path.as_str()
    };
    candidate.contains(needle)
}

pub fn scan(root: &Path) -> Result<Vec<Entry>> {
    crate::fs_safe::canonical_safe_root(root)?;
    // Verify the workspace root itself is readable before walking subdirectories.
    std::fs::read_dir(root).context("Could not read the workspace folder")?;
    let mut raw_entries = Vec::new();
    let mut known_dirs = HashSet::new();
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .parents(false)
        .require_git(false)
        .git_ignore(true)
        .git_global(false)
        .follow_links(false)
        .filter_entry(|entry| !crate::fs_safe::is_reserved_name(entry.file_name()))
        .build();
    for result in walker {
        let entry = match result {
            Ok(entry) => entry,
            Err(err)
                if err.io_error().is_some_and(|e| {
                    matches!(
                        e.kind(),
                        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound
                    )
                }) =>
            {
                // Skip unreadable or transiently removed entries instead of aborting the scan.
                continue;
            }
            Err(err) => return Err(err).context("Could not read the workspace tree"),
        };
        if entry.depth() == 0 {
            continue;
        }
        let Some(kind) = entry.file_type() else {
            continue;
        };
        // Do not follow symlinks into other workspaces or special files.
        if kind.is_file() || kind.is_dir() {
            let rel = entry.path().strip_prefix(root)?.to_path_buf();
            let is_dir = kind.is_dir();
            if is_dir {
                known_dirs.insert(rel.clone());
            }
            raw_entries.push((rel, is_dir));
        }
    }
    let mut children_by_parent: HashMap<PathBuf, Vec<(PathBuf, bool)>> = HashMap::new();
    for (path, is_directory) in raw_entries {
        let mut parent = path.parent().unwrap_or(Path::new(""));
        while !parent.as_os_str().is_empty() && !known_dirs.contains(parent) {
            parent = parent.parent().unwrap_or(Path::new(""));
        }
        children_by_parent
            .entry(parent.to_path_buf())
            .or_default()
            .push((path, is_directory));
    }
    let tree = build_subtree(Path::new(""), &mut children_by_parent);
    Ok(tree)
}

fn build_subtree(
    parent: &Path,
    children_by_parent: &mut HashMap<PathBuf, Vec<(PathBuf, bool)>>,
) -> Vec<Entry> {
    let Some(items) = children_by_parent.remove(parent) else {
        return Vec::new();
    };
    let mut entries: Vec<Entry> = items
        .into_iter()
        .map(|(path, is_directory)| {
            let children = if is_directory {
                build_subtree(&path, children_by_parent)
            } else {
                Vec::new()
            };
            Entry {
                path,
                is_directory,
                children,
            }
        })
        .collect();
    entries.sort_by(|a, b| {
        b.is_directory
            .cmp(&a.is_directory)
            .then_with(|| a.path.cmp(&b.path))
    });
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn tree_respects_ignores_without_a_git_repository() {
        let dir = tempfile::tempdir().unwrap();
        for path in ["auth/nested", ".git", ".posterman", "env"] {
            fs::create_dir_all(dir.path().join(path)).unwrap();
        }
        for path in [
            "users.http",
            "auth/login.http",
            "auth/nested/test.http",
            "env/dev.env",
            ".env.local",
            "ignored.http",
            ".git/config",
            ".posterman/cache",
        ] {
            fs::write(dir.path().join(path), "").unwrap();
        }
        // Workspace .gitignore still applies when the global excludes file is ignored.
        fs::write(dir.path().join(".gitignore"), "ignored.http\n.env.local\n").unwrap();
        let tree = scan(dir.path()).unwrap();
        assert_eq!(tree[0].path, Path::new("auth"));
        assert_eq!(tree[0].children[0].path, Path::new("auth/nested"));
        assert_eq!(
            tree[0].children[0].children[0].path,
            Path::new("auth/nested/test.http")
        );
        assert!(
            tree.iter()
                .any(|entry| entry.path == Path::new("users.http"))
        );
        for excluded in [".git", ".posterman", ".env.local", "ignored.http"] {
            assert!(!tree.iter().any(|entry| entry.path == Path::new(excluded)));
        }
        let paths = file_paths(&tree);
        assert!(paths.contains(&PathBuf::from("auth/nested/test.http")));
        assert!(!paths.contains(&PathBuf::from("auth")));
        assert!(!paths.contains(&PathBuf::from(".posterman/cache")));
        assert!(!paths.contains(&PathBuf::from("ignored.http")));
    }

    #[test]
    fn filter_tree_matches_nested_files_and_whole_matching_folders() {
        let dir = tempfile::tempdir().unwrap();
        for path in ["auth/nested", "env"] {
            fs::create_dir_all(dir.path().join(path)).unwrap();
        }
        for path in [
            "users.http",
            "auth/login.http",
            "auth/nested/refresh.http",
            "env/dev.env",
        ] {
            fs::write(dir.path().join(path), "").unwrap();
        }
        let tree = scan(dir.path()).unwrap();

        assert_eq!(
            directory_paths(&tree),
            vec![
                PathBuf::from("auth"),
                PathBuf::from("auth/nested"),
                PathBuf::from("env"),
            ]
        );

        // Blank query returns the full tree unchanged.
        assert_eq!(filter_tree(&tree, "   "), tree);

        // File match keeps ancestor directories and prunes siblings.
        let filtered = filter_tree(&tree, "REFRESH");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].path, Path::new("auth"));
        assert_eq!(filtered[0].children.len(), 1);
        assert_eq!(filtered[0].children[0].path, Path::new("auth/nested"));
        assert_eq!(
            file_paths(&filtered),
            vec![PathBuf::from("auth/nested/refresh.http")]
        );

        // Directory match keeps its entire subtree.
        let auth_only = filter_tree(&tree, "auth");
        assert_eq!(
            file_paths(&auth_only),
            vec![
                PathBuf::from("auth/login.http"),
                PathBuf::from("auth/nested/refresh.http"),
            ]
        );

        // Unmatched query yields an empty tree.
        assert!(filter_tree(&tree, "nonexistent").is_empty());

        // Querying "http" does not match every file via the `.http` extension.
        assert!(filter_tree(&tree, "http").is_empty());

        // A file whose stem actually contains "http" still matches "http".
        fs::write(dir.path().join("auth/httpbin.http"), "").unwrap();
        let tree_with_http = scan(dir.path()).unwrap();
        assert_eq!(
            file_paths(&filter_tree(&tree_with_http, "http")),
            vec![PathBuf::from("auth/httpbin.http")]
        );
        // Partial extension queries like `login.h` still match `login.http`.
        assert_eq!(
            file_paths(&filter_tree(&tree_with_http, "login.h")),
            vec![PathBuf::from("auth/login.http")]
        );
        // Non-ASCII filenames match case-insensitively.
        fs::write(dir.path().join("auth/café.http"), "").unwrap();
        let tree_with_unicode = scan(dir.path()).unwrap();
        assert_eq!(
            file_paths(&filter_tree(&tree_with_unicode, "CAFÉ")),
            vec![PathBuf::from("auth/café.http")]
        );
        // Explicit `filename.http` queries still match that specific file.
        assert_eq!(
            file_paths(&filter_tree(&tree_with_http, "login.http")),
            vec![PathBuf::from("auth/login.http")]
        );
        // Searching `.http` explicitly matches `.http` files.
        assert_eq!(
            file_paths(&filter_tree(&tree_with_http, ".http")),
            vec![
                PathBuf::from("auth/httpbin.http"),
                PathBuf::from("auth/login.http"),
                PathBuf::from("auth/nested/refresh.http"),
                PathBuf::from("users.http"),
            ]
        );
    }

    #[test]
    fn filter_tree_by_type_and_counts_match_syntax_kinds_and_prune_empty_dirs() {
        let dir = tempfile::tempdir().unwrap();
        for path in ["auth", "env", "docs"] {
            fs::create_dir_all(dir.path().join(path)).unwrap();
        }
        for path in [
            "auth/login.http",
            "auth/get-token.http",
            "auth/get-token.http.js",
            "env/dev.env",
            "env/prod.env",
            ".env.local",
            "scripts.mjs",
            "docs/README.md",
        ] {
            fs::write(dir.path().join(path), "").unwrap();
        }
        let tree = scan(dir.path()).unwrap();

        assert_eq!(
            count_file_types(&tree),
            FileTypeCounts {
                total: 8,
                http: 2,
                env: 3,
                js: 2,
            }
        );

        let http_only = filter_tree_by_type(&tree, FileTypeFilter::Http);
        assert_eq!(
            file_paths(&http_only),
            vec![
                PathBuf::from("auth/get-token.http"),
                PathBuf::from("auth/login.http"),
            ]
        );
        assert_eq!(directory_paths(&http_only), vec![PathBuf::from("auth")]);

        let env_only = filter_tree_by_type(&tree, FileTypeFilter::Env);
        assert_eq!(
            file_paths(&env_only),
            vec![
                PathBuf::from(".env.local"),
                PathBuf::from("env/dev.env"),
                PathBuf::from("env/prod.env"),
            ]
        );
        assert_eq!(directory_paths(&env_only), vec![PathBuf::from("env")]);

        let js_only = filter_tree_by_type(&tree, FileTypeFilter::Js);
        assert_eq!(
            file_paths(&js_only),
            vec![
                PathBuf::from("auth/get-token.http.js"),
                PathBuf::from("scripts.mjs"),
            ]
        );
        assert_eq!(directory_paths(&js_only), vec![PathBuf::from("auth")]);

        // Combining search query first lets counts reflect the active search text.
        let token_search = filter_tree(&tree, "token");
        assert_eq!(
            count_file_types(&token_search),
            FileTypeCounts {
                total: 2,
                http: 1,
                env: 0,
                js: 1,
            }
        );
        assert_eq!(
            file_paths(&filter_tree_by_type(&token_search, FileTypeFilter::Js)),
            vec![PathBuf::from("auth/get-token.http.js")]
        );
    }

    #[test]
    fn scan_excludes_git_and_posterman_case_insensitively() {
        let dir = tempfile::tempdir().unwrap();
        for path in [".GIT", ".Posterman", "api"] {
            fs::create_dir_all(dir.path().join(path)).unwrap();
        }
        fs::write(dir.path().join(".GIT/HEAD"), "").unwrap();
        fs::write(dir.path().join(".Posterman/cache"), "").unwrap();
        fs::write(dir.path().join("api/users.http"), "").unwrap();
        let tree = scan(dir.path()).unwrap();
        let paths = file_paths(&tree);
        assert_eq!(paths, vec![PathBuf::from("api/users.http")]);
    }

    #[test]
    fn scan_ignores_parent_gitignore_and_rejects_reserved_roots() {
        let outer = tempfile::tempdir().unwrap();
        fs::write(outer.path().join(".gitignore"), "*.http\n").unwrap();
        let workspace = outer.path().join("workspace");
        fs::create_dir_all(workspace.join(".git")).unwrap();
        fs::write(workspace.join("users.http"), "").unwrap();

        let tree = scan(&workspace).unwrap();
        assert_eq!(file_paths(&tree), vec![PathBuf::from("users.http")]);
        assert!(scan(&workspace.join(".git")).is_err());
    }
}
