use anyhow::{Context, Result, bail};
use std::{
    ffi::OsStr,
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

/// Maximum size for editable text files, environment files, and OpenAPI specs (8 MiB).
pub const MAX_TEXT_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// A workspace-relative file or directory rename/deletion used to synchronize
/// caches, pins, UI state, and in-flight requests in one pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathMutation<'a> {
    FileRenamed { old: &'a Path, new: &'a Path },
    DirRenamed { old: &'a Path, new: &'a Path },
    FileDeleted(&'a Path),
    DirDeleted(&'a Path),
}

impl<'a> PathMutation<'a> {
    /// If `path` is affected by a rename, return its rewritten workspace-relative path.
    /// Returns `None` for deletions or unaffected paths.
    pub fn rewrite(&self, path: &Path) -> Option<PathBuf> {
        match *self {
            Self::FileRenamed { old, new } => (path == old).then(|| new.to_path_buf()),
            Self::DirRenamed { old, new } => {
                let rest = path.strip_prefix(old).ok()?;
                Some(if rest.as_os_str().is_empty() {
                    new.to_path_buf()
                } else {
                    new.join(rest)
                })
            }
            Self::FileDeleted(_) | Self::DirDeleted(_) => None,
        }
    }

    /// Whether `path` was removed by a file or directory deletion.
    pub fn matches_deleted(&self, path: &Path) -> bool {
        match *self {
            Self::FileDeleted(target) => path == target,
            Self::DirDeleted(dir) => path.starts_with(dir),
            Self::FileRenamed { .. } | Self::DirRenamed { .. } => false,
        }
    }

    /// Whether `path` is affected by this mutation (either renamed or deleted).
    pub fn affects(&self, path: &Path) -> bool {
        match *self {
            Self::FileRenamed { old, .. } | Self::FileDeleted(old) => path == old,
            Self::DirRenamed { old, .. } | Self::DirDeleted(old) => path.starts_with(old),
        }
    }

    /// Whether this mutation is a no-op (e.g. renaming a path to itself).
    pub fn is_noop(&self) -> bool {
        match *self {
            Self::FileRenamed { old, new } | Self::DirRenamed { old, new } => old == new,
            Self::FileDeleted(_) | Self::DirDeleted(_) => false,
        }
    }
}

/// Returns `true` if `name` matches a Windows reserved device name (e.g. `CON`, `NUL`, `COM1`, `LPT9`),
/// ignoring any extension after the first `.`.
pub fn is_windows_device_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let mut end = 0;
    while end < bytes.len() && bytes[end] != b'.' {
        end += 1;
    }
    while end > 0 && bytes[end - 1] == b' ' {
        end -= 1;
    }
    let stem = &bytes[..end];
    ["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved.as_bytes()))
        || (stem.len() == 4
            && (stem[..3].eq_ignore_ascii_case(b"COM") || stem[..3].eq_ignore_ascii_case(b"LPT"))
            && matches!(stem[3], b'1'..=b'9'))
}

/// Returns `true` if `name` is a reserved workspace internal directory (`.git` or `.reqdeck`).
pub fn is_reserved_name(name: &OsStr) -> bool {
    name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".reqdeck")
}

/// Reject workspace roots that point inside `.git` or `.reqdeck` internals.
pub fn check_root_safe(root: &Path) -> Result<()> {
    if root
        .components()
        .any(|part| matches!(part, Component::Normal(name) if is_reserved_name(name)))
    {
        bail!("Git internals and .reqdeck cache cannot be modified");
    }
    Ok(())
}

/// Verify `root` is outside `.git`/`.reqdeck`, canonicalize it, and verify the canonical path
/// is also outside `.git`/`.reqdeck`.
pub fn canonical_safe_root(root: &Path) -> Result<PathBuf> {
    check_root_safe(root)?;
    let canonical_root = root
        .canonicalize()
        .context("Workspace folder is no longer available")?;
    check_root_safe(&canonical_root)?;
    Ok(canonical_root)
}

/// Returns `true` if `name` is a portable component name (no Windows device names,
/// trailing dots/spaces, control characters, or reserved punctuation).
fn is_portable_component_name(name: &str) -> bool {
    !(is_windows_device_name(name)
        || matches!(name.as_bytes().last(), Some(b'.' | b' '))
        || name.chars().any(|ch| {
            ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\')
        }))
}

/// Validate a single workspace-relative path component for portability and safety.
pub fn check_component_name(name: &OsStr) -> Result<()> {
    if is_reserved_name(name) {
        bail!("Git internals and .reqdeck cache cannot be modified");
    }
    if !is_portable_component_name(&name.to_string_lossy()) {
        bail!(
            "File names must be portable: no control characters, Windows device names, reserved punctuation, or trailing dots/spaces"
        );
    }
    Ok(())
}

/// Extract validated normal components from a non-empty workspace-relative path.
pub fn normal_components(relative: &Path) -> Result<Vec<&OsStr>> {
    if relative.as_os_str().is_empty() || relative.is_absolute() {
        bail!("Enter a workspace-relative file path");
    }
    let mut names = Vec::new();
    for part in relative.components() {
        let Component::Normal(name) = part else {
            bail!("File paths cannot contain parent traversal or absolute prefixes");
        };
        check_component_name(name)?;
        names.push(name);
    }
    if names.is_empty() {
        bail!("Enter a workspace-relative file path");
    }
    Ok(names)
}

/// Normalize a user-supplied workspace-relative path (e.g. `./auth/login.http` or
/// `auth\login.http`) into a clean relative [`PathBuf`] with only normal components,
/// matching [`crate::explorer::scan`] and [`crate::response_ref::ResponseCache`] keys.
///
/// Rejects empty paths, NUL bytes, absolute paths, Windows drive prefixes, parent
/// traversal (`..`), and reserved `.git`/`.reqdeck` segments.
pub fn normalize_workspace_relative(path: &Path) -> Result<PathBuf> {
    if path.as_os_str().is_empty() || path.is_absolute() {
        bail!("Invalid workspace-relative path");
    }
    if let Some(raw) = path.to_str() {
        if raw.contains('\0') {
            bail!("Invalid workspace-relative path");
        }
        if raw.starts_with('/') || raw.starts_with('\\') || has_windows_drive_prefix(raw) {
            bail!("Invalid workspace-relative path");
        }
        let mut normalized = PathBuf::new();
        for segment in raw.split(['/', '\\']) {
            if segment.is_empty() || segment == "." {
                continue;
            }
            if segment == ".." || has_windows_drive_prefix(segment) {
                bail!("Invalid workspace-relative path");
            }
            let os = OsStr::new(segment);
            if is_reserved_name(os) {
                bail!("Git internals and .reqdeck cache cannot be read");
            }
            normalized.push(os);
        }
        if normalized.as_os_str().is_empty() {
            bail!("Invalid workspace-relative path");
        }
        return Ok(normalized);
    }

    let mut normalized = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) => {
                if is_reserved_name(name) {
                    bail!("Git internals and .reqdeck cache cannot be read");
                }
                normalized.push(name);
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("Invalid workspace-relative path");
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        bail!("Invalid workspace-relative path");
    }
    Ok(normalized)
}

/// Extract normal components from a non-empty workspace-relative path, rejecting
/// parent traversal, absolute prefixes, and `.git`/`.reqdeck` segments.
/// Does not enforce Windows portability rules so existing files on Unix can still be read.
fn workspace_relative_parts(relative: &Path) -> Result<Vec<&OsStr>> {
    if relative.as_os_str().is_empty() || relative.is_absolute() {
        bail!("Invalid workspace-relative path");
    }
    let mut parts = Vec::new();
    for part in relative.components() {
        let Component::Normal(name) = part else {
            bail!("Invalid workspace-relative path");
        };
        if is_reserved_name(name) {
            bail!("Git internals and .reqdeck cache cannot be modified");
        }
        parts.push(name);
    }
    if parts.is_empty() {
        bail!("Invalid workspace-relative path");
    }
    Ok(parts)
}

/// Resolve an existing file inside `root` without following symlinks, verifying `root` is safe
/// and `relative` is a non-empty workspace-relative path outside `.git`/`.reqdeck`.
pub fn resolve_existing_in_workspace(root: &Path, relative: &Path) -> Result<PathBuf> {
    let parts = workspace_relative_parts(relative)?;
    let canonical_root = canonical_safe_root(root)?;
    let mut current = canonical_root.clone();
    for name in &parts {
        current.push(name);
        let metadata = fs::symlink_metadata(&current)
            .with_context(|| format!("Could not open {}", relative.display()))?;
        if metadata.file_type().is_symlink() {
            bail!(
                "{} cannot be opened through a symlink",
                format_posix_path(relative)
            );
        }
    }
    let path = current
        .canonicalize()
        .with_context(|| format!("Could not open {}", relative.display()))?;
    check_root_safe(&path)?;
    if !path.starts_with(&canonical_root) {
        bail!("{} is outside the workspace", relative.display());
    }
    Ok(path)
}

fn has_windows_drive_prefix(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Normalize a file reference (such as `./avatar.png` or `../fixtures/data.bin`) relative to
/// `base_file`'s parent directory inside the workspace, rejecting absolute paths, drive prefixes,
/// NUL bytes, workspace escapes, and `.git`/`.reqdeck` segments.
pub fn normalize_relative_file_in_workspace(base_file: &Path, reference: &str) -> Result<PathBuf> {
    let trimmed = reference.trim();
    if trimmed.is_empty() {
        bail!("File reference path cannot be empty");
    }
    if trimmed.contains('\0') {
        bail!("File reference path contains a NUL byte");
    }
    if trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || has_windows_drive_prefix(trimmed)
        || Path::new(trimmed).is_absolute()
    {
        bail!("File reference '{trimmed}' must be a workspace-relative path");
    }

    let mut stack: Vec<String> = Vec::new();
    if let Some(parent) = base_file.parent() {
        for component in parent.components() {
            match component {
                Component::Normal(name) => {
                    let name = name.to_string_lossy().into_owned();
                    if has_windows_drive_prefix(&name) {
                        bail!("Invalid base file path");
                    }
                    stack.push(name);
                }
                Component::CurDir => {}
                _ => bail!("Invalid base file path"),
            }
        }
    }

    for segment in trimmed.split(['/', '\\']) {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            if stack.pop().is_none() {
                bail!("File reference '{trimmed}' escapes the workspace");
            }
            continue;
        }
        if has_windows_drive_prefix(segment) {
            bail!("File reference '{trimmed}' cannot contain a drive prefix");
        }
        if is_reserved_name(OsStr::new(segment)) {
            bail!("Git internals and .reqdeck cache cannot be read");
        }
        stack.push(segment.to_owned());
    }

    if stack.is_empty() {
        bail!("File reference '{trimmed}' does not name a file");
    }

    Ok(stack.iter().collect())
}

#[cfg(target_os = "linux")]
fn open_regular_no_follow(path: &Path, display_name: &str) -> Result<fs::File> {
    let fd = rustix::fs::open(
        path,
        rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::CLOEXEC
            | rustix::fs::OFlags::NONBLOCK,
        rustix::fs::Mode::empty(),
    )
    .map_err(|err| {
        if err == rustix::io::Errno::LOOP {
            anyhow::anyhow!("{display_name} cannot be opened through a symlink")
        } else {
            anyhow::Error::new(std::io::Error::from(err))
                .context(format!("Could not open {display_name}"))
        }
    })?;
    Ok(fs::File::from(fd))
}

#[cfg(not(target_os = "linux"))]
fn open_regular_no_follow(path: &Path, display_name: &str) -> Result<fs::File> {
    let metadata =
        fs::symlink_metadata(path).with_context(|| format!("Could not read {display_name}"))?;
    if metadata.file_type().is_symlink() {
        bail!("{display_name} cannot be opened through a symlink");
    }
    if !metadata.is_file() {
        bail!("{display_name} is not a regular file");
    }
    fs::File::open(path).with_context(|| format!("Could not open {display_name}"))
}

#[cfg(target_os = "linux")]
fn open_workspace_file_no_follow_optional(
    root: &Path,
    relative: &Path,
    display_name: &str,
) -> Result<Option<fs::File>> {
    let parts = workspace_relative_parts(relative)?;
    let Some((last, dirs)) = parts.split_last() else {
        bail!("Invalid workspace-relative path");
    };
    let canonical_root = canonical_safe_root(root)?;

    let mut dir = rustix::fs::open(
        &canonical_root,
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .map_err(|err| {
        anyhow::Error::new(std::io::Error::from(err))
            .context("Workspace folder is no longer available")
    })?;

    for name in dirs {
        dir = match rustix::fs::openat(
            &dir,
            *name,
            rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::DIRECTORY
                | rustix::fs::OFlags::NOFOLLOW
                | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(rustix::io::Errno::LOOP) => {
                bail!("{display_name} cannot be opened through a symlink");
            }
            Err(rustix::io::Errno::NOTDIR) => {
                bail!("Parent path of {display_name} is not a folder");
            }
            Err(err) => {
                return Err(anyhow::Error::new(std::io::Error::from(err))
                    .context(format!("Could not open {display_name}")));
            }
        };
    }

    let fd = match rustix::fs::openat(
        &dir,
        *last,
        rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::CLOEXEC
            | rustix::fs::OFlags::NONBLOCK,
        rustix::fs::Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(rustix::io::Errno::LOOP) => {
            bail!("{display_name} cannot be opened through a symlink");
        }
        Err(rustix::io::Errno::ISDIR) => {
            bail!("{display_name} is not a regular file");
        }
        Err(err) => {
            return Err(anyhow::Error::new(std::io::Error::from(err))
                .context(format!("Could not open {display_name}")));
        }
    };
    let file = fs::File::from(fd);
    let metadata = file
        .metadata()
        .with_context(|| format!("Could not read {display_name}"))?;
    if !metadata.is_file() {
        bail!("{display_name} is not a regular file");
    }
    Ok(Some(file))
}

#[cfg(not(target_os = "linux"))]
fn open_workspace_file_no_follow_optional(
    root: &Path,
    relative: &Path,
    display_name: &str,
) -> Result<Option<fs::File>> {
    let parts = workspace_relative_parts(relative)?;
    let canonical_root = canonical_safe_root(root)?;
    let mut current = canonical_root.clone();
    for (index, name) in parts.iter().enumerate() {
        current.push(name);
        let is_last = index + 1 == parts.len();
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    bail!("{display_name} cannot be opened through a symlink");
                }
                if is_last {
                    if !metadata.is_file() {
                        bail!("{display_name} is not a regular file");
                    }
                } else if !metadata.is_dir() {
                    bail!("Parent path of {display_name} is not a folder");
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("Could not open {display_name}"));
            }
        }
    }
    let canonical = current
        .canonicalize()
        .with_context(|| format!("Could not open {display_name}"))?;
    check_root_safe(&canonical)?;
    if !canonical.starts_with(&canonical_root) {
        bail!("{display_name} is outside the workspace");
    }
    let file = open_regular_no_follow(&canonical, display_name)?;
    Ok(Some(file))
}

fn open_workspace_file_no_follow(
    root: &Path,
    relative: &Path,
    display_name: &str,
) -> Result<fs::File> {
    open_workspace_file_no_follow_optional(root, relative, display_name)?.ok_or_else(|| {
        anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::NotFound))
            .context(format!("Could not open {display_name}"))
    })
}

fn read_open_file_bytes_bounded(
    file: fs::File,
    max_bytes: u64,
    display_name: &str,
    limit_desc: &str,
) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .with_context(|| format!("Could not read {display_name}"))?;
    if bytes.len() as u64 > max_bytes {
        bail!("{display_name} exceeds the {limit_desc}");
    }
    Ok(bytes)
}

fn read_open_file_utf8_bounded(
    file: fs::File,
    max_bytes: u64,
    display_name: &str,
    limit_desc: &str,
) -> Result<String> {
    let bytes = read_open_file_bytes_bounded(file, max_bytes, display_name, limit_desc)?;
    String::from_utf8(bytes).with_context(|| format!("{display_name} must be UTF-8 text"))
}

fn read_file_bytes_bounded(
    file: fs::File,
    max_bytes: u64,
    display_name: &str,
    limit_desc: &str,
) -> Result<Vec<u8>> {
    let metadata = file
        .metadata()
        .with_context(|| format!("Could not read {display_name}"))?;
    if !metadata.is_file() {
        bail!("{display_name} is not a regular file");
    }
    if metadata.len() > max_bytes {
        bail!("{display_name} exceeds the {limit_desc}");
    }
    read_open_file_bytes_bounded(file, max_bytes, display_name, limit_desc)
}

fn read_file_utf8_bounded(
    file: fs::File,
    max_bytes: u64,
    display_name: &str,
    limit_desc: &str,
) -> Result<String> {
    let bytes = read_file_bytes_bounded(file, max_bytes, display_name, limit_desc)?;
    String::from_utf8(bytes).with_context(|| format!("{display_name} must be UTF-8 text"))
}

/// Read up to `max_bytes` from a regular file as UTF-8 text (follows symlinks; intended for
/// user-selected external files such as OpenAPI specs).
pub fn read_utf8_bounded(
    path: &Path,
    max_bytes: u64,
    display_name: &str,
    limit_desc: &str,
) -> Result<String> {
    let file = fs::File::open(path).with_context(|| format!("Could not open {display_name}"))?;
    read_file_utf8_bounded(file, max_bytes, display_name, limit_desc)
}

/// Read up to `max_bytes` raw bytes from an optional regular file (follows symlinks; intended for
/// user-local files outside workspaces). Returns `Ok(None)` if the file does not exist.
pub fn read_bytes_bounded_optional(
    path: &Path,
    max_bytes: u64,
    display_name: &str,
    limit_desc: &str,
) -> Result<Option<Vec<u8>>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("Could not open {display_name}")),
    };
    read_file_bytes_bounded(file, max_bytes, display_name, limit_desc).map(Some)
}

/// Read up to `max_bytes` raw bytes from a regular file without following a symlink at `path`.
pub fn read_bytes_bounded_no_follow(
    path: &Path,
    max_bytes: u64,
    display_name: &str,
    limit_desc: &str,
) -> Result<Vec<u8>> {
    let file = open_regular_no_follow(path, display_name)?;
    read_file_bytes_bounded(file, max_bytes, display_name, limit_desc)
}

/// Open and read up to `max_bytes` raw bytes from a workspace-relative regular file without
/// following symlinks at any path component (using `openat` + `O_NOFOLLOW` on Linux).
pub fn read_workspace_bytes_bounded(
    root: &Path,
    relative: &Path,
    max_bytes: u64,
    display_name: &str,
    limit_desc: &str,
) -> Result<Vec<u8>> {
    let file = open_workspace_file_no_follow(root, relative, display_name)?;
    read_file_bytes_bounded(file, max_bytes, display_name, limit_desc)
}

/// Open and read up to `max_bytes` raw bytes from an optional workspace-relative regular file
/// without following symlinks at any path component (using `openat` + `O_NOFOLLOW` on Linux).
/// Returns `Ok(None)` only when the file or an intermediate directory does not exist; symlinks,
/// directories, unreadable files, and oversized files return `Err`.
pub fn read_workspace_bytes_bounded_optional(
    root: &Path,
    relative: &Path,
    max_bytes: u64,
    display_name: &str,
    limit_desc: &str,
) -> Result<Option<Vec<u8>>> {
    let Some(file) = open_workspace_file_no_follow_optional(root, relative, display_name)? else {
        return Ok(None);
    };
    read_file_bytes_bounded(file, max_bytes, display_name, limit_desc).map(Some)
}

/// Lightweight file metadata stamp used by in-memory caches (such as the workspace request index)
/// to avoid re-reading unchanged files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    pub modified: Option<std::time::SystemTime>,
    pub len: u64,
}

/// Open and read up to `max_bytes` UTF-8 text from a workspace-relative regular file without
/// following symlinks at any path component (using `openat` + `O_NOFOLLOW` on Linux).
pub fn read_workspace_utf8_bounded(
    root: &Path,
    relative: &Path,
    max_bytes: u64,
    display_name: &str,
    limit_desc: &str,
) -> Result<String> {
    let file = open_workspace_file_no_follow(root, relative, display_name)?;
    read_file_utf8_bounded(file, max_bytes, display_name, limit_desc)
}

/// Open a workspace-relative regular file without following symlinks and read its UTF-8 text
/// up to `max_bytes` only when its `(modified, len)` [`FileStamp`] differs from `cached_stamp`.
///
/// Returns `Ok(None)` when the file still matches `cached_stamp` (and has a known mtime),
/// or `Ok(Some((stamp, text)))` when the file was read.
pub fn read_workspace_utf8_if_changed(
    root: &Path,
    relative: &Path,
    cached_stamp: Option<FileStamp>,
    max_bytes: u64,
    display_name: &str,
    limit_desc: &str,
) -> Result<Option<(FileStamp, String)>> {
    let file = open_workspace_file_no_follow(root, relative, display_name)?;
    let metadata = file
        .metadata()
        .with_context(|| format!("Could not read {display_name}"))?;
    if !metadata.is_file() {
        bail!("{display_name} is not a regular file");
    }
    if metadata.len() > max_bytes {
        bail!("{display_name} exceeds the {limit_desc}");
    }
    let stamp = FileStamp {
        modified: metadata.modified().ok(),
        len: metadata.len(),
    };
    if stamp.modified.is_some() && cached_stamp == Some(stamp) {
        return Ok(None);
    }
    let text = read_open_file_utf8_bounded(file, max_bytes, display_name, limit_desc)?;
    Ok(Some((stamp, text)))
}

/// Open and read up to `max_bytes` UTF-8 text from an optional workspace-relative regular file
/// without following symlinks at any path component (using `openat` + `O_NOFOLLOW` on Linux).
/// Returns `Ok(None)` when the file or an intermediate directory does not exist.
pub fn read_workspace_utf8_optional(
    root: &Path,
    relative: &Path,
    max_bytes: u64,
    display_name: &str,
    limit_desc: &str,
) -> Result<Option<String>> {
    let Some(file) = open_workspace_file_no_follow_optional(root, relative, display_name)? else {
        return Ok(None);
    };
    read_file_utf8_bounded(file, max_bytes, display_name, limit_desc).map(Some)
}

/// Check whether `relative` is an existing regular file inside `root` without following symlinks
/// at any path component.
pub fn workspace_regular_file_exists(root: &Path, relative: &Path) -> Result<bool> {
    let display = format_posix_path(relative);
    Ok(open_workspace_file_no_follow_optional(root, relative, &display)?.is_some())
}

/// Normalize a file reference relative to `base_file` inside `root` and read up to `max_bytes`
/// raw bytes without following symlinks at any component.
pub fn read_relative_bytes_bounded(
    root: &Path,
    base_file: &Path,
    reference: &str,
    max_bytes: u64,
    limit_desc: &str,
) -> Result<Vec<u8>> {
    let relative = normalize_relative_file_in_workspace(base_file, reference)?;
    let display = format_posix_path(&relative);
    read_workspace_bytes_bounded(root, &relative, max_bytes, &display, limit_desc)
}

/// Normalize a file reference relative to `base_file` inside `root` and read up to `max_bytes`
/// UTF-8 text without following symlinks at any component.
pub fn read_relative_utf8_bounded(
    root: &Path,
    base_file: &Path,
    reference: &str,
    max_bytes: u64,
    limit_desc: &str,
) -> Result<String> {
    let relative = normalize_relative_file_in_workspace(base_file, reference)?;
    let display = format_posix_path(&relative);
    read_workspace_utf8_bounded(root, &relative, max_bytes, &display, limit_desc)
}

fn write_temp_file_synced(
    path: &Path,
    bytes: &[u8],
    create_err: impl FnOnce() -> String,
    write_err: impl FnOnce() -> String,
    sync_err: impl FnOnce() -> String,
) -> Result<tempfile::NamedTempFile> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent).with_context(create_err)?;
    temp.write_all(bytes).with_context(write_err)?;
    temp.as_file().sync_all().with_context(sync_err)?;
    Ok(temp)
}

/// Atomically create a brand-new file at `path` using a sibling `NamedTempFile` and
/// `persist_noclobber`, syncing before persist and refusing to overwrite an existing file.
///
/// Callers must validate parent directories against symlinks and workspace traversal first.
pub(crate) fn write_atomic_noclobber(path: &Path, bytes: &[u8], display_name: &str) -> Result<()> {
    let temp = write_temp_file_synced(
        path,
        bytes,
        || format!("Could not create {display_name}"),
        || format!("Could not write {display_name}"),
        || format!("Could not sync {display_name}"),
    )?;
    temp.persist_noclobber(path)
        .map_err(|err| err.error)
        .with_context(|| {
            format!("Could not create {display_name} (existing files are never overwritten)")
        })?;
    Ok(())
}

/// Atomically replace `path` using a sibling `NamedTempFile`, optionally preserving existing
/// file permissions. Syncs file contents before persisting so interrupted writes never truncate.
pub fn write_atomic(path: &Path, bytes: &[u8], preserve_permissions: bool) -> Result<()> {
    let target_permissions = if preserve_permissions {
        let metadata = fs::symlink_metadata(path)
            .with_context(|| format!("Could not inspect {}", path.display()))?;
        if metadata.file_type().is_symlink() {
            bail!("Refusing to overwrite symlink at {}", path.display());
        }
        Some(metadata.permissions())
    } else {
        None
    };

    let temp = write_temp_file_synced(
        path,
        bytes,
        || "Could not create temporary file".into(),
        || "Could not write file".into(),
        || "Could not sync file".into(),
    )?;
    if let Some(perms) = &target_permissions {
        temp.as_file().set_permissions(perms.clone())?;
    }
    if let Err(persist_err) = temp.persist(path) {
        #[cfg(windows)]
        if let Some(mut perms) = target_permissions
            && perms.readonly()
        {
            // On Windows, `NamedTempFile::drop` cannot unlink a read-only file.
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = persist_err.file.as_file().set_permissions(perms);
        }
        return Err(persist_err.error).context("Could not replace file");
    }
    Ok(())
}

/// Format a path using forward slashes (`/`), suitable for display and cross-platform keys.
pub fn format_posix_path(path: &Path) -> String {
    let mut out = String::new();
    for component in path.components() {
        match component {
            // A root already supplies its separator; treating it as a regular component
            // would turn `/home` into `//home` on Unix.
            Component::RootDir => out.push('/'),
            Component::Prefix(prefix) => {
                out.push_str(&prefix.as_os_str().to_string_lossy().replace('\\', "/"));
            }
            Component::CurDir | Component::ParentDir | Component::Normal(_) => {
                if !out.is_empty() && !out.ends_with('/') {
                    out.push('/');
                }
                out.push_str(&component.as_os_str().to_string_lossy());
            }
        }
    }
    out
}

/// Encode a strict workspace-relative path (normal UTF-8 components only) with `/` separators.
pub fn encode_posix_relative(path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => parts.push(name.to_str()?.to_owned()),
            _ => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Formatted display metadata for an open workspace directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceDisplayPath {
    /// Short basename shown as the primary title (e.g. `reqdeck-dev-wrkspc`).
    pub folder_name: String,
    /// Human-readable full path with Windows verbatim prefixes (`\\?\`, `\\?\UNC\`) stripped.
    pub display_path: String,
    /// Short uppercase-friendly location badge for the workspace popover (e.g. `WSL · archVCP` or `Workspace`).
    pub location_badge: String,
    /// Subtle one-line location subtitle for the sidebar workspace switcher.
    pub subtitle: Option<String>,
}

/// Strip Windows extended-length verbatim prefixes (`\\?\UNC\...` -> `\\...`, `\\?\C:\...` -> `C:\...`)
/// and extract clean folder name, WSL distro metadata, and parent subtitle for UI display.
pub fn format_workspace_path(root: &Path) -> WorkspaceDisplayPath {
    let raw = root.display().to_string();
    let display_path = strip_windows_verbatim_prefix(&raw);

    let wsl_distro = extract_wsl_distro(&display_path);
    let folder_name = extract_basename(&display_path)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| display_path.clone());

    let (location_badge, subtitle) = if let Some(distro) = wsl_distro {
        let label = format!("WSL · {distro}");
        (label.clone(), Some(label))
    } else {
        let subtitle = extract_parent_hint(&display_path);
        ("Workspace".to_owned(), subtitle)
    };

    WorkspaceDisplayPath {
        folder_name,
        display_path,
        location_badge,
        subtitle,
    }
}

fn strip_windows_verbatim_prefix(raw: &str) -> String {
    if let Some(rest) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix(r"\\?\unc\"))
    {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.to_owned()
    }
}

fn extract_wsl_distro(display_path: &str) -> Option<&str> {
    let lower = display_path.to_ascii_lowercase();
    let prefix_len = if lower.starts_with(r"\\wsl.localhost\") {
        r"\\wsl.localhost\".len()
    } else if lower.starts_with(r"\\wsl$\") {
        r"\\wsl$\".len()
    } else {
        return None;
    };
    let rest = &display_path[prefix_len..];
    let distro = rest.split(['\\', '/']).next()?;
    (!distro.is_empty()).then_some(distro)
}

fn extract_basename(display_path: &str) -> Option<&str> {
    let trimmed = display_path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return None;
    }
    trimmed.rsplit(['/', '\\']).next()
}

fn extract_parent_hint(display_path: &str) -> Option<String> {
    let sep = if display_path.contains('\\') && !display_path.contains('/') {
        '\\'
    } else {
        '/'
    };
    let trimmed = display_path.trim_end_matches(['/', '\\']);
    let idx = trimmed.rfind(['/', '\\'])?;
    let parent = &trimmed[..idx];
    if parent.is_empty() || parent == r"\" {
        return Some(sep.to_string());
    }
    let parts: Vec<&str> = parent
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .collect();
    match parts.as_slice() {
        [] => None,
        [single] => Some(if parent.starts_with('/') {
            format!("/{single}")
        } else {
            (*single).to_owned()
        }),
        [.., prev, last] => {
            if parts.len() == 2 && !parent.starts_with('/') && !parent.starts_with(r"\\") {
                Some(format!("{prev}{sep}{last}"))
            } else {
                Some(format!("…{sep}{prev}{sep}{last}"))
            }
        }
    }
}

/// Decode a persisted POSIX/portable relative path, rejecting empty, absolute, drive-prefixed,
/// NUL-containing, or parent-traversal paths.
pub fn decode_posix_relative(raw: &str) -> Option<PathBuf> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return None;
    }
    let mut path = PathBuf::new();
    for segment in raw.split(['/', '\\']) {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || has_windows_drive_prefix(segment)
            || is_reserved_name(OsStr::new(segment))
        {
            return None;
        }
        path.push(segment);
    }
    if path.as_os_str().is_empty() {
        None
    } else {
        Some(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_device_names_detected_case_insensitively() {
        for name in [
            "CON", "con.http", "NUL", "aux.env", "COM1", "com9.txt", "LPT1", "lpt9",
        ] {
            assert!(is_windows_device_name(name), "expected device name: {name}");
        }
        for name in ["console.http", "COM0", "COM10", "LPT0", "users.http"] {
            assert!(
                !is_windows_device_name(name),
                "unexpected device name: {name}"
            );
        }
    }

    #[test]
    fn posix_path_formatting_preserves_root_and_relative_separators() {
        assert_eq!(
            format_posix_path(Path::new("/home/me/api/users.http")),
            "/home/me/api/users.http"
        );
        assert_eq!(format_posix_path(Path::new("/")), "/");
        assert_eq!(
            format_posix_path(Path::new("auth/login.http")),
            "auth/login.http"
        );
        assert_eq!(format_posix_path(Path::new(".")), ".");
    }

    #[test]
    fn posix_relative_roundtrip_and_sanitization() {
        assert_eq!(
            encode_posix_relative(Path::new("auth/login.http")).as_deref(),
            Some("auth/login.http")
        );
        assert_eq!(
            decode_posix_relative("auth/login.http"),
            Some(PathBuf::from("auth/login.http"))
        );
        assert_eq!(
            decode_posix_relative("v1:users.http"),
            Some(PathBuf::from("v1:users.http"))
        );
        for bad in [
            "",
            "/",
            "/etc/passwd",
            "C:/win",
            "../up",
            "a/../b",
            "a//b",
            "a\0b",
            ".git/config",
            "sub/.GIT/config",
            ".reqdeck/state.json",
        ] {
            assert_eq!(decode_posix_relative(bad), None, "should reject {bad:?}");
        }
    }

    #[test]
    fn resolve_existing_rejects_empty_git_reqdeck_and_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/config"), "[core]\n").unwrap();
        fs::create_dir_all(root.join(".reqdeck")).unwrap();
        fs::write(root.join(".reqdeck/state.json"), "{}").unwrap();
        fs::write(root.join("users.http"), "GET https://api.test\n").unwrap();

        assert!(resolve_existing_in_workspace(root, Path::new("users.http")).is_ok());
        assert!(resolve_existing_in_workspace(root, Path::new("")).is_err());
        assert!(resolve_existing_in_workspace(root, Path::new(".git/config")).is_err());
        assert!(resolve_existing_in_workspace(root, Path::new(".GIT/config")).is_err());
        assert!(resolve_existing_in_workspace(root, Path::new(".reqdeck/state.json")).is_err());
        assert!(resolve_existing_in_workspace(&root.join(".git"), Path::new("config")).is_err());

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("users.http"), root.join("alias.http")).unwrap();
            assert!(resolve_existing_in_workspace(root, Path::new("alias.http")).is_err());
        }
    }

    #[test]
    fn resolve_relative_file_handles_siblings_parents_and_rejects_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("api/users")).unwrap();
        fs::create_dir_all(root.join("fixtures")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join("api/users/avatar.png"), b"\x89PNG").unwrap();
        fs::write(root.join("fixtures/payload.bin"), b"\x00\x01\x02").unwrap();
        fs::write(root.join(".git/config"), "[core]\n").unwrap();

        let base = Path::new("api/users/upload.http");

        // Sibling relative path.
        assert_eq!(
            normalize_relative_file_in_workspace(base, "./avatar.png").unwrap(),
            PathBuf::from("api/users/avatar.png")
        );
        let bytes = read_relative_bytes_bounded(root, base, "./avatar.png", 1024, "1 KiB").unwrap();
        assert_eq!(bytes, b"\x89PNG");

        // Parent traversal staying inside the workspace.
        assert_eq!(
            normalize_relative_file_in_workspace(base, "../../fixtures/payload.bin").unwrap(),
            PathBuf::from("fixtures/payload.bin")
        );
        let bytes =
            read_relative_bytes_bounded(root, base, "../../fixtures/payload.bin", 1024, "1 KiB")
                .unwrap();
        assert_eq!(bytes, b"\x00\x01\x02");

        // Escaping workspace, absolute paths, drive prefixes, directories, .git, and empty.
        for bad in [
            "",
            "   ",
            ".",
            "./",
            "../../../etc/passwd",
            "/etc/passwd",
            "C:\\Windows\\win.ini",
            "C:/Windows/win.ini",
            "A\\A:",
            "./C:secret.txt",
            "a/../C:secret.txt",
            "../../fixtures",
            "../../.git/config",
            "../../.git/../fixtures/payload.bin",
            "missing.bin",
        ] {
            assert!(
                read_relative_bytes_bounded(root, base, bad, 1024, "1 KiB").is_err(),
                "expected rejection for {bad:?}"
            );
        }

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                root.join("fixtures/payload.bin"),
                root.join("api/users/link.bin"),
            )
            .unwrap();
            assert!(read_relative_bytes_bounded(root, base, "./link.bin", 1024, "1 KiB").is_err());
        }
    }

    #[test]
    fn no_follow_and_workspace_reads_reject_symlinks_and_directories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("api/nested")).unwrap();
        fs::create_dir_all(root.join("fixtures")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join("fixtures/data.bin"), b"\x00\x01hello").unwrap();
        fs::write(root.join("fixtures/tpl.txt"), "hello utf8").unwrap();
        fs::write(root.join(".git/config"), "[core]\n").unwrap();

        let base = Path::new("api/nested/req.http");
        assert_eq!(
            read_relative_bytes_bounded(root, base, "../../fixtures/data.bin", 64, "64 B limit")
                .unwrap(),
            b"\x00\x01hello"
        );
        assert_eq!(
            read_relative_utf8_bounded(root, base, "../../fixtures/tpl.txt", 64, "64 B limit")
                .unwrap(),
            "hello utf8"
        );
        // Oversized, non-UTF-8, directory, and .git are rejected.
        assert!(
            read_relative_bytes_bounded(root, base, "../../fixtures/data.bin", 3, "3 B limit")
                .is_err()
        );
        assert!(
            read_relative_utf8_bounded(root, base, "../../fixtures", 64, "64 B limit").is_err()
        );
        assert!(
            read_relative_bytes_bounded(root, base, "../../.git/config", 64, "64 B limit").is_err()
        );

        #[cfg(unix)]
        {
            // Leaf file symlink rejected directly by no_follow and workspace reads.
            let file_link = root.join("api/nested/file_link.bin");
            std::os::unix::fs::symlink(root.join("fixtures/data.bin"), &file_link).unwrap();
            let err = read_bytes_bounded_no_follow(&file_link, 64, "file_link.bin", "64 B limit")
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("symlink"),
                "expected symlink error, got: {err:#}"
            );
            let err = read_relative_bytes_bounded(root, base, "./file_link.bin", 64, "64 B limit")
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("symlink"),
                "expected symlink error, got: {err:#}"
            );

            // Intermediate directory symlink rejected by workspace reads.
            std::os::unix::fs::symlink(root.join("fixtures"), root.join("api/dir_link")).unwrap();
            assert!(
                read_relative_bytes_bounded(root, base, "../dir_link/data.bin", 64, "64 B limit")
                    .is_err()
            );
            assert!(
                read_relative_utf8_bounded(root, base, "../dir_link/tpl.txt", 64, "64 B limit")
                    .is_err()
            );
        }
    }

    #[test]
    fn optional_workspace_reads_and_existence_allow_unix_names_and_reject_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("users.http"), "GET https://api.test\n").unwrap();

        assert_eq!(
            read_workspace_utf8_optional(
                root,
                Path::new("missing.http"),
                64,
                "missing.http",
                "64 B limit"
            )
            .unwrap(),
            None
        );
        assert!(!workspace_regular_file_exists(root, Path::new("missing.http")).unwrap());
        assert!(workspace_regular_file_exists(root, Path::new("users.http")).unwrap());
        assert_eq!(
            read_workspace_utf8_optional(
                root,
                Path::new("users.http"),
                64,
                "users.http",
                "64 B limit"
            )
            .unwrap()
            .as_deref(),
            Some("GET https://api.test\n")
        );

        #[cfg(unix)]
        {
            // Windows-nonportable names on Unix still work for existing-file reads.
            let colon_name = Path::new("v1:users.http");
            fs::write(root.join(colon_name), "GET https://api.test/v1\n").unwrap();
            assert!(workspace_regular_file_exists(root, colon_name).unwrap());
            assert_eq!(
                read_workspace_utf8_optional(root, colon_name, 64, "v1:users.http", "64 B limit")
                    .unwrap()
                    .as_deref(),
                Some("GET https://api.test/v1\n")
            );

            // Symlinks are rejected both for reads and for write_atomic(preserve_permissions = true).
            let link = root.join("link.http");
            std::os::unix::fs::symlink(root.join("users.http"), &link).unwrap();
            assert!(workspace_regular_file_exists(root, Path::new("link.http")).is_err());
            assert!(
                read_workspace_utf8_optional(
                    root,
                    Path::new("link.http"),
                    64,
                    "link.http",
                    "64 B limit"
                )
                .is_err()
            );
            assert!(write_atomic(&link, b"new", true).is_err());
        }
    }

    #[test]
    fn path_mutation_rewrites_and_matches_files_and_directories() {
        let file_rename = PathMutation::FileRenamed {
            old: Path::new("auth/login.http"),
            new: Path::new("auth/token.http"),
        };
        assert_eq!(
            file_rename.rewrite(Path::new("auth/login.http")),
            Some(PathBuf::from("auth/token.http"))
        );
        assert_eq!(file_rename.rewrite(Path::new("auth/other.http")), None);
        assert!(file_rename.affects(Path::new("auth/login.http")));
        assert!(!file_rename.matches_deleted(Path::new("auth/login.http")));
        assert!(!file_rename.is_noop());

        let dir_rename = PathMutation::DirRenamed {
            old: Path::new("auth"),
            new: Path::new("security"),
        };
        assert_eq!(
            dir_rename.rewrite(Path::new("auth")),
            Some(PathBuf::from("security"))
        );
        assert_eq!(
            dir_rename.rewrite(Path::new("auth/v2/login.http")),
            Some(PathBuf::from("security/v2/login.http"))
        );
        assert_eq!(dir_rename.rewrite(Path::new("auth2/login.http")), None);
        assert!(dir_rename.affects(Path::new("auth/v2/login.http")));

        let file_del = PathMutation::FileDeleted(Path::new("users.http"));
        assert!(file_del.matches_deleted(Path::new("users.http")));
        assert!(!file_del.matches_deleted(Path::new("users/list.http")));
        assert_eq!(file_del.rewrite(Path::new("users.http")), None);

        let dir_del = PathMutation::DirDeleted(Path::new("auth"));
        assert!(dir_del.matches_deleted(Path::new("auth")));
        assert!(dir_del.matches_deleted(Path::new("auth/login.http")));
        assert!(!dir_del.matches_deleted(Path::new("auth2/login.http")));

        assert!(
            PathMutation::FileRenamed {
                old: Path::new("a.http"),
                new: Path::new("a.http"),
            }
            .is_noop()
        );
    }

    #[test]
    fn read_bytes_bounded_handles_u64_max_without_overflow() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.txt");
        fs::write(&file, b"hello bounded").unwrap();

        let bytes = read_bytes_bounded_optional(&file, u64::MAX, "sample.txt", "max limit")
            .unwrap()
            .unwrap();
        assert_eq!(bytes, b"hello bounded");
    }

    #[test]
    fn write_atomic_cleans_up_temp_files_when_persist_fails() {
        let dir = tempfile::tempdir().unwrap();
        // Persisting onto an existing directory fails on all platforms; verify no `.tmp*` leaks.
        let target_dir = dir.path().join("existing_dir");
        fs::create_dir(&target_dir).unwrap();

        assert!(write_atomic(&target_dir, b"payload", true).is_err());
        let entries: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec!["existing_dir"]);
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        fn safe_segment() -> impl Strategy<Value = String> {
            "[a-zA-Z0-9_-]{1,10}".prop_filter("non-reserved segment", |s| {
                !is_windows_device_name(s) && !is_reserved_name(OsStr::new(s))
            })
        }

        proptest! {
            #[test]
            fn normalized_relative_paths_never_escape_or_touch_reserved_dirs(
                base_dirs in prop::collection::vec(safe_segment(), 0..4),
                reference in "[a-zA-Z0-9./\\\\:_ \0-]{0,40}",
            ) {
                let mut base = PathBuf::new();
                for dir in &base_dirs {
                    base.push(dir);
                }
                base.push("req.http");

                if let Ok(normalized) = normalize_relative_file_in_workspace(&base, &reference) {
                    prop_assert!(!normalized.is_absolute());
                    let mut count = 0usize;
                    for comp in normalized.components() {
                        match comp {
                            Component::Normal(name) => {
                                prop_assert!(!is_reserved_name(name));
                                prop_assert!(!name.to_string_lossy().contains('\0'));
                                count += 1;
                            }
                            other => prop_assert!(false, "unexpected component: {other:?}"),
                        }
                    }
                    prop_assert!(count >= 1);
                }
            }

            #[test]
            fn excessive_parent_traversal_is_always_rejected(
                base_dirs in prop::collection::vec(safe_segment(), 0..4),
                extra_ups in 1usize..4,
                leaf in safe_segment(),
            ) {
                let mut base = PathBuf::new();
                for dir in &base_dirs {
                    base.push(dir);
                }
                base.push("req.http");

                let ups = "../".repeat(base_dirs.len() + extra_ups);
                let reference = format!("{ups}{leaf}");
                prop_assert!(normalize_relative_file_in_workspace(&base, &reference).is_err());
            }

            #[test]
            fn path_mutation_algebra_is_consistent(
                dir_a in safe_segment(),
                dir_b in safe_segment(),
                child in safe_segment(),
            ) {
                let old_dir = PathBuf::from(&dir_a);
                let new_dir = PathBuf::from(&dir_b);
                let nested = old_dir.join(&child);
                let sibling = PathBuf::from(format!("{dir_a}_other")).join(&child);

                let dir_rename = PathMutation::DirRenamed { old: &old_dir, new: &new_dir };
                prop_assert_eq!(dir_rename.is_noop(), dir_a == dir_b);
                prop_assert!(!dir_rename.matches_deleted(&nested));
                prop_assert!(dir_rename.affects(&old_dir));
                prop_assert_eq!(dir_rename.rewrite(&old_dir), Some(new_dir.clone()));
                prop_assert!(dir_rename.affects(&nested));
                prop_assert_eq!(dir_rename.rewrite(&nested), Some(new_dir.join(&child)));
                prop_assert!(!dir_rename.affects(&sibling));
                prop_assert_eq!(dir_rename.rewrite(&sibling), None);

                let dir_delete = PathMutation::DirDeleted(&old_dir);
                prop_assert!(!dir_delete.is_noop());
                prop_assert!(dir_delete.matches_deleted(&old_dir));
                prop_assert!(dir_delete.matches_deleted(&nested));
                prop_assert!(!dir_delete.matches_deleted(&sibling));
                prop_assert_eq!(dir_delete.rewrite(&nested), None);

                let file_rename = PathMutation::FileRenamed { old: &nested, new: &sibling };
                prop_assert!(!file_rename.is_noop());
                prop_assert!(file_rename.affects(&nested));
                prop_assert_eq!(file_rename.rewrite(&nested), Some(sibling.clone()));
                prop_assert!(!file_rename.affects(&old_dir));

                let file_delete = PathMutation::FileDeleted(&nested);
                prop_assert!(!file_delete.is_noop());
                prop_assert!(file_delete.matches_deleted(&nested));
                prop_assert!(!file_delete.matches_deleted(&old_dir));
                prop_assert!(!file_delete.matches_deleted(&sibling));
                prop_assert_eq!(file_delete.rewrite(&nested), None);
            }
        }
    }

    #[test]
    fn formats_workspace_paths_cleanly_across_wsl_windows_and_posix() {
        let wsl = format_workspace_path(Path::new(
            r"\\?\UNC\wsl.localhost\archVCP\home\siprianus\reqdeck-dev-wrkspc",
        ));
        assert_eq!(wsl.folder_name, "reqdeck-dev-wrkspc");
        assert_eq!(
            wsl.display_path,
            r"\\wsl.localhost\archVCP\home\siprianus\reqdeck-dev-wrkspc"
        );
        assert_eq!(wsl.location_badge, "WSL · archVCP");
        assert_eq!(wsl.subtitle.as_deref(), Some("WSL · archVCP"));

        let win = format_workspace_path(Path::new(r"\\?\C:\Users\dev\code\reqdeck"));
        assert_eq!(win.folder_name, "reqdeck");
        assert_eq!(win.display_path, r"C:\Users\dev\code\reqdeck");
        assert_eq!(win.location_badge, "Workspace");
        assert_eq!(win.subtitle.as_deref(), Some(r"…\dev\code"));

        let posix = format_workspace_path(Path::new("/home/siprianus/btc/reqdeck"));
        assert_eq!(posix.folder_name, "reqdeck");
        assert_eq!(posix.display_path, "/home/siprianus/btc/reqdeck");
        assert_eq!(posix.location_badge, "Workspace");
        assert_eq!(posix.subtitle.as_deref(), Some("…/siprianus/btc"));
    }

    #[test]
    fn normalize_workspace_relative_strips_curdir_and_rejects_unsafe_paths() {
        assert_eq!(
            normalize_workspace_relative(Path::new("./users.http")).unwrap(),
            PathBuf::from("users.http")
        );
        assert_eq!(
            normalize_workspace_relative(Path::new("./auth/./login.http")).unwrap(),
            PathBuf::from("auth").join("login.http")
        );
        assert_eq!(
            normalize_workspace_relative(Path::new(r"auth\login.http")).unwrap(),
            PathBuf::from("auth").join("login.http")
        );
        for bad in [
            "",
            ".",
            "./",
            "/etc/passwd",
            r"\Windows\win.ini",
            "C:/users.http",
            "../outside.http",
            "auth/../users.http",
            ".git/config",
            "sub/.ReqDeck/cache",
            "a\0b.http",
        ] {
            assert!(
                normalize_workspace_relative(Path::new(bad)).is_err(),
                "expected error for {bad:?}"
            );
        }
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::*;

    #[kani::proof]
    #[kani::unwind(6)]
    fn reserved_git_rejected_in_all_ascii_cases() {
        let mut git = *b".git";
        for b in &mut git[1..] {
            if kani::any() {
                *b = b.to_ascii_uppercase();
            }
        }
        // SAFETY: Every byte is valid ASCII.
        let git_str = unsafe { std::str::from_utf8_unchecked(&git) };
        assert!(is_reserved_name(OsStr::new(git_str)));
    }

    #[kani::proof]
    #[kani::unwind(10)]
    fn reserved_reqdeck_rejected_in_all_ascii_cases() {
        let mut reqdeck = *b".reqdeck";
        for b in &mut reqdeck[1..] {
            if kani::any() {
                *b = b.to_ascii_uppercase();
            }
        }
        // SAFETY: Every byte is valid ASCII.
        let reqdeck_str = unsafe { std::str::from_utf8_unchecked(&reqdeck) };
        assert!(is_reserved_name(OsStr::new(reqdeck_str)));
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn windows_serial_and_parallel_device_names_rejected_in_all_cases() {
        let mut dev = if kani::any() { *b"com1" } else { *b"lpt1" };
        for b in &mut dev[..3] {
            if kani::any() {
                *b = b.to_ascii_uppercase();
            }
        }
        let digit: u8 = kani::any();
        kani::assume((b'1'..=b'9').contains(&digit));
        dev[3] = digit;

        // SAFETY: Every byte is valid ASCII.
        let dev_str = unsafe { std::str::from_utf8_unchecked(&dev) };
        assert!(is_windows_device_name(dev_str));
        assert!(!is_portable_component_name(dev_str));
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn windows_fixed_device_names_rejected_with_extensions_and_spaces() {
        let idx: u8 = kani::any();
        kani::assume(idx < 4);
        let base = match idx {
            0 => *b"con",
            1 => *b"prn",
            2 => *b"aux",
            _ => *b"nul",
        };
        let mut buf = [base[0], base[1], base[2], b' ', b'.', b't'];
        for b in &mut buf[..3] {
            if kani::any() {
                *b = b.to_ascii_uppercase();
            }
        }
        let with_ext: bool = kani::any();
        let slice = if with_ext { &buf[..] } else { &buf[..3] };
        // SAFETY: Every byte is valid ASCII.
        let name = unsafe { std::str::from_utf8_unchecked(slice) };
        assert!(is_windows_device_name(name));
        assert!(!is_portable_component_name(name));
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn control_chars_and_reserved_punctuation_always_rejected() {
        let b: u8 = kani::any();
        kani::assume(b < 128);
        let trailing_buf = [b'a', b];
        let interior_buf = [b'a', b, b'z'];
        // SAFETY: All bytes are `< 128` (valid ASCII UTF-8).
        let trailing = unsafe { std::str::from_utf8_unchecked(&trailing_buf) };
        let interior = unsafe { std::str::from_utf8_unchecked(&interior_buf) };

        let bad_anywhere = (b as char).is_control()
            || matches!(b, b'<' | b'>' | b':' | b'"' | b'|' | b'?' | b'*' | b'\\');
        let bad_trailing = bad_anywhere || matches!(b, b'.' | b' ');

        assert_eq!(is_portable_component_name(trailing), !bad_trailing);
        assert_eq!(is_portable_component_name(interior), !bad_anywhere);
    }
}
