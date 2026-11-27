use anyhow::{Context, Result};
use ignore::WalkBuilder;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub is_directory: bool,
    pub children: Vec<Entry>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Open(PathBuf),
    Create(PathBuf),
    CreateDir(PathBuf),
    Rename(PathBuf),
    RenameDir(PathBuf),
    Delete(PathBuf),
    DeleteDir(PathBuf),
}

pub fn file_paths(entries: &[Entry]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for entry in entries {
        if entry.is_directory {
            paths.extend(file_paths(&entry.children));
        } else {
            paths.push(entry.path.clone());
        }
    }
    paths.sort();
    paths
}

pub fn scan(root: &Path) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .git_ignore(true)
        .git_global(false)
        .follow_links(false)
        .filter_entry(|entry| entry.file_name() != ".git" && entry.file_name() != ".posterman")
        .build();
    for result in walker {
        let entry = result.context("Could not read the workspace tree")?;
        if entry.depth() == 0 {
            continue;
        }
        let Some(kind) = entry.file_type() else {
            continue;
        };
        // Do not follow symlinks into other workspaces or special files.
        if kind.is_file() || kind.is_dir() {
            entries.push((
                entry.path().strip_prefix(root)?.to_path_buf(),
                kind.is_dir(),
            ));
        }
    }
    entries.sort_by(|(a, _), (b, _)| a.cmp(b));
    let mut tree = Vec::new();
    for (path, is_directory) in entries {
        insert(&mut tree, path, is_directory);
    }
    sort_tree(&mut tree);
    Ok(tree)
}

fn insert(tree: &mut Vec<Entry>, path: PathBuf, is_directory: bool) {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        if let Some(directory) = tree.iter_mut().find(|entry| entry.path == parent) {
            directory.children.push(Entry {
                path,
                is_directory,
                children: Vec::new(),
            });
            return;
        }
        for entry in tree.iter_mut().filter(|entry| entry.is_directory) {
            if parent.starts_with(&entry.path) {
                insert(&mut entry.children, path, is_directory);
                return;
            }
        }
    }
    tree.push(Entry {
        path,
        is_directory,
        children: Vec::new(),
    });
}

fn sort_tree(tree: &mut [Entry]) {
    tree.sort_by(|a, b| {
        b.is_directory
            .cmp(&a.is_directory)
            .then_with(|| a.path.cmp(&b.path))
    });
    for entry in tree {
        sort_tree(&mut entry.children);
    }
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
}
