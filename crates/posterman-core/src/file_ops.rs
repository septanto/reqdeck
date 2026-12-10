use crate::fs_safe;
use anyhow::{Context, Result, bail};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Fingerprint {
    length: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
}

#[derive(Clone, Debug)]
pub struct FileTicket {
    pub path: PathBuf,
    root: PathBuf,
    fingerprint: Fingerprint,
}

enum ParentMode {
    /// All parent directories must already exist.
    MustExist,
    /// Missing parent directories are allowed; the final target must not already exist.
    AllowMissingParentsForNewFile,
    /// Missing parent directories are created on disk safely (never following symlinks).
    CreateMissingParents,
}

/// Walk each validated normal component of `relative` under `root`, rejecting symlinks,
/// `.git`/`.posterman`, traversal, and nonportable names.
fn walk_components(root: &Path, relative: &Path, mode: ParentMode) -> Result<PathBuf> {
    fs_safe::check_root_safe(root)?;
    let parts = fs_safe::normal_components(relative)?;
    let mut path = root.to_path_buf();
    for (index, name) in parts.iter().enumerate() {
        path.push(name);
        let is_last = index + 1 == parts.len();
        match mode {
            ParentMode::MustExist => match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    bail!("File operations do not follow symlinks")
                }
                Ok(metadata) if !is_last && !metadata.is_dir() => {
                    bail!("Parent path is not a folder")
                }
                Ok(_) => {}
                Err(error) if is_last && error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error).context("Parent folders must already exist"),
            },
            ParentMode::AllowMissingParentsForNewFile => match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    bail!("File operations do not follow symlinks");
                }
                Ok(_) if is_last => {
                    bail!(
                        "{} already exists; files are never overwritten",
                        relative.display()
                    );
                }
                Ok(metadata) if !metadata.is_dir() => {
                    bail!("Parent path is not a folder");
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    // Remaining components do not exist on disk yet; keep validating their names.
                }
                Err(error) => return Err(error).context("Could not inspect destination"),
            },
            ParentMode::CreateMissingParents => {
                if !is_last {
                    match fs::symlink_metadata(&path) {
                        Ok(metadata) if metadata.file_type().is_symlink() => {
                            bail!("File operations do not follow symlinks");
                        }
                        Ok(metadata) if metadata.is_dir() => {}
                        Ok(_) => bail!("Parent path is not a folder"),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            fs::create_dir(&path).with_context(|| {
                                format!("Could not create folder for {}", relative.display())
                            })?;
                        }
                        Err(error) => return Err(error).context("Could not inspect parent folder"),
                    }
                }
            }
        }
    }
    Ok(path)
}

/// Guard all mutations, not just UI input. Parents must already exist, and no
/// component may be a symlink, app cache, git internals, or a nonportable name.
fn checked_path(root: &Path, relative: &Path) -> Result<PathBuf> {
    walk_components(root, relative, ParentMode::MustExist)
}

/// Validate a brand-new file path whose parent directories may need to be created.
/// Existing parent folders are allowed if they are real directories inside the
/// workspace (never symlinks), while the target file itself must not exist.
pub fn check_new_file_with_parents(root: &Path, relative: &Path) -> Result<()> {
    walk_components(root, relative, ParentMode::AllowMissingParentsForNewFile)?;
    Ok(())
}

/// Pre-flight check a batch of new files. Returns `(path, error_message)` for each invalid
/// or colliding destination (including case-insensitive duplicates and file-vs-folder
/// prefix conflicts within the batch).
pub fn validate_new_batch(root: &Path, paths: &[&Path]) -> Vec<(PathBuf, String)> {
    let mut errors = Vec::new();
    let mut seen_files: HashSet<String> = HashSet::new();
    let mut seen_dirs: HashSet<String> = HashSet::new();
    for &relative in paths {
        let normalized = fs_safe::format_posix_path(relative).to_ascii_lowercase();
        if !normalized.is_empty() {
            if seen_files.contains(&normalized) {
                errors.push((
                    relative.to_path_buf(),
                    format!("Duplicate destination path: {}", relative.display()),
                ));
                continue;
            }
            if seen_dirs.contains(&normalized) {
                errors.push((
                    relative.to_path_buf(),
                    format!(
                        "Destination path {} conflicts with a folder needed by another file in this batch",
                        relative.display()
                    ),
                ));
                continue;
            }
            let mut prefix_conflict = false;
            let mut idx = 0;
            while let Some(slash) = normalized[idx..].find('/') {
                let prefix = &normalized[..idx + slash];
                if seen_files.contains(prefix) {
                    prefix_conflict = true;
                    break;
                }
                idx += slash + 1;
            }
            if prefix_conflict {
                errors.push((
                    relative.to_path_buf(),
                    format!(
                        "Destination path {} conflicts with another file in this batch",
                        relative.display()
                    ),
                ));
                continue;
            }
            seen_files.insert(normalized.clone());
            let mut idx = 0;
            while let Some(slash) = normalized[idx..].find('/') {
                seen_dirs.insert(normalized[..idx + slash].to_owned());
                idx += slash + 1;
            }
        }
        if let Err(err) = check_new_file_with_parents(root, relative) {
            errors.push((relative.to_path_buf(), format!("{err:#}")));
        }
    }
    errors
}

fn ensure_parents_safe(root: &Path, relative: &Path) -> Result<PathBuf> {
    walk_components(root, relative, ParentMode::CreateMissingParents)
}

/// Atomically pre-flight validate and write a batch of brand-new files without
/// ever overwriting existing files or following symlinks.
pub fn write_new_batch(root: &Path, files: &[(&Path, &str)]) -> Result<()> {
    let paths: Vec<&Path> = files.iter().map(|(p, _)| *p).collect();
    let errors = validate_new_batch(root, &paths);
    if let Some((_, first)) = errors.first() {
        bail!("{first}");
    }

    for (written, &(relative, contents)) in files.iter().enumerate() {
        let write_result = (|| -> Result<()> {
            let path = ensure_parents_safe(root, relative)?;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .with_context(|| {
                    format!(
                        "Could not create {} (existing files are never overwritten)",
                        relative.display()
                    )
                })?;
            file.write_all(contents.as_bytes())
                .with_context(|| format!("Could not write {}", relative.display()))?;
            file.sync_all()
                .with_context(|| format!("Could not sync {}", relative.display()))?;
            Ok(())
        })();

        if let Err(err) = write_result {
            if written > 0 {
                bail!(
                    "Failed writing {} after {written} file(s) had already been written: {err:#}",
                    relative.display()
                );
            }
            return Err(err);
        }
    }
    Ok(())
}

pub fn check_destination(root: &Path, relative: &Path) -> Result<()> {
    let path = checked_path(root, relative)?;
    match fs::symlink_metadata(path) {
        Ok(_) => bail!(
            "{} already exists; files are never overwritten",
            relative.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).context("Could not inspect destination"),
    }
}

pub fn create(root: &Path, relative: &Path) -> Result<()> {
    let path = checked_path(root, relative)?;
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| {
            format!(
                "Could not create {} (existing files are never overwritten)",
                relative.display()
            )
        })?;
    file.sync_all()
        .context("File created, but could not sync it")?;
    Ok(())
}

fn fingerprint(root: &Path, relative: &Path) -> Result<Fingerprint> {
    let path = checked_path(root, relative)?;
    let metadata = fs::symlink_metadata(path).context("File is no longer available")?;
    if !metadata.is_file() {
        bail!("Only regular files can be renamed or deleted; folders are never removed");
    }
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Ok(Fingerprint {
        length: metadata.len(),
        modified: metadata.modified().ok(),
        #[cfg(unix)]
        device: metadata.dev(),
        #[cfg(unix)]
        inode: metadata.ino(),
    })
}

pub fn ticket(root: &Path, relative: &Path) -> Result<FileTicket> {
    Ok(FileTicket {
        path: relative.to_path_buf(),
        root: root.to_path_buf(),
        fingerprint: fingerprint(root, relative)?,
    })
}

pub fn check_ticket(root: &Path, ticket: &FileTicket) -> Result<()> {
    if root != ticket.root {
        bail!("Workspace changed since the dialog opened");
    }
    if fingerprint(root, &ticket.path)? != ticket.fingerprint {
        bail!(
            "{} changed since the dialog opened. Cancel and try again after reviewing the file.",
            ticket.path.display()
        );
    }
    Ok(())
}

fn is_case_only_rename(source: &Path, destination: &Path) -> bool {
    #[cfg(any(windows, target_os = "macos"))]
    {
        source != destination
            && source
                .to_string_lossy()
                .eq_ignore_ascii_case(&destination.to_string_lossy())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (source, destination);
        false
    }
}

pub fn rename(root: &Path, ticket: &FileTicket, destination: &Path) -> Result<()> {
    check_ticket(root, ticket)?;
    let source = checked_path(root, &ticket.path)?;
    if ticket.path == destination {
        return Ok(());
    }
    let destination_path = checked_path(root, destination)?;
    if is_case_only_rename(&ticket.path, destination) {
        fs::rename(&source, &destination_path).with_context(|| {
            format!(
                "Could not rename {} to {}",
                ticket.path.display(),
                destination.display()
            )
        })?;
        return Ok(());
    }
    check_destination(root, destination)?;
    rename_noclobber(&source, &destination_path).with_context(|| {
        format!(
            "Could not rename {} to {}",
            ticket.path.display(),
            destination.display()
        )
    })
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn rename_noclobber(source: &Path, destination: &Path) -> Result<()> {
    rename_noclobber_atomic(source, destination)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn rename_noclobber(source: &Path, destination: &Path) -> Result<()> {
    // Portable no-clobber fallback on filesystems supporting hard links.
    fs::hard_link(source, destination)?;
    fs::remove_file(source)
        .context("New path created, but old path could not be removed; both paths remain")?;
    Ok(())
}

pub fn delete(root: &Path, ticket: &FileTicket) -> Result<()> {
    check_ticket(root, ticket)?;
    fs::remove_file(checked_path(root, &ticket.path)?)
        .with_context(|| format!("Could not delete {}", ticket.path.display()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ChildKind {
    File,
    Dir,
    Symlink,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ChildStamp {
    name: String,
    kind: ChildKind,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(windows)]
    modified: Option<SystemTime>,
}

/// A directory identity plus its direct children. Replacing the directory, or
/// emptying and refilling it, must not match a ticket taken before the change.
#[derive(Clone, Debug, PartialEq, Eq)]
struct DirFingerprint {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    children: Vec<ChildStamp>,
}

#[derive(Clone, Debug)]
pub struct DirTicket {
    pub path: PathBuf,
    root: PathBuf,
    fingerprint: DirFingerprint,
}

fn child_stamp(path: &Path, name: String) -> Result<ChildStamp> {
    let metadata = fs::symlink_metadata(path).context("Could not inspect folder contents")?;
    let file_type = metadata.file_type();
    let kind = if file_type.is_symlink() {
        ChildKind::Symlink
    } else if file_type.is_dir() {
        ChildKind::Dir
    } else if file_type.is_file() {
        ChildKind::File
    } else {
        ChildKind::Other
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(ChildStamp {
            name,
            kind,
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }
    #[cfg(windows)]
    {
        Ok(ChildStamp {
            name,
            kind,
            modified: metadata.modified().ok(),
        })
    }
    #[cfg(not(any(unix, windows)))]
    {
        Ok(ChildStamp { name, kind })
    }
}

fn dir_fingerprint(root: &Path, relative: &Path) -> Result<DirFingerprint> {
    let path = checked_path(root, relative)?;
    let metadata = fs::symlink_metadata(&path).context("Folder is no longer available")?;
    if metadata.file_type().is_symlink() {
        bail!("File operations do not follow symlinks");
    }
    if !metadata.is_dir() {
        bail!("Only folders can be created, renamed, or deleted this way");
    }
    let mut children = Vec::new();
    for entry in fs::read_dir(&path).context("Could not read folder contents")? {
        let entry = entry?;
        children.push(child_stamp(
            &entry.path(),
            entry.file_name().to_string_lossy().into_owned(),
        )?);
    }
    children.sort_by(|left, right| left.name.cmp(&right.name));
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(DirFingerprint {
            device: metadata.dev(),
            inode: metadata.ino(),
            children,
        })
    }
    #[cfg(not(unix))]
    {
        Ok(DirFingerprint { children })
    }
}

pub fn dir_ticket(root: &Path, relative: &Path) -> Result<DirTicket> {
    Ok(DirTicket {
        path: relative.to_path_buf(),
        root: root.to_path_buf(),
        fingerprint: dir_fingerprint(root, relative)?,
    })
}

pub fn check_dir_ticket(root: &Path, ticket: &DirTicket) -> Result<()> {
    if root != ticket.root {
        bail!("Workspace changed since the dialog opened");
    }
    if dir_fingerprint(root, &ticket.path)? != ticket.fingerprint {
        bail!(
            "{} changed since the dialog opened. Cancel and try again after reviewing the folder.",
            ticket.path.display()
        );
    }
    Ok(())
}

/// Creates one folder in an existing parent. Missing parents are not created.
pub fn create_dir(root: &Path, relative: &Path) -> Result<()> {
    let path = checked_path(root, relative)?;
    fs::create_dir(&path).with_context(|| {
        format!(
            "Could not create {} (existing folders are never replaced, and parent folders must already exist)",
            relative.display()
        )
    })?;
    Ok(())
}

pub fn rename_dir(root: &Path, ticket: &DirTicket, destination: &Path) -> Result<()> {
    check_dir_ticket(root, ticket)?;
    if ticket.path == destination {
        return Ok(());
    }
    if destination.starts_with(&ticket.path) {
        bail!("Cannot move a folder into itself");
    }
    let source = checked_path(root, &ticket.path)?;
    let destination_path = checked_path(root, destination)?;
    if is_case_only_rename(&ticket.path, destination) {
        fs::rename(&source, &destination_path).with_context(|| {
            format!(
                "Could not rename {} to {}",
                ticket.path.display(),
                destination.display()
            )
        })?;
        return Ok(());
    }
    check_destination(root, destination)?;
    rename_dir_noclobber(&source, &destination_path).with_context(|| {
        format!(
            "Could not rename {} to {}",
            ticket.path.display(),
            destination.display()
        )
    })
}

pub fn delete_dir(root: &Path, ticket: &DirTicket) -> Result<()> {
    check_dir_ticket(root, ticket)?;
    fs::remove_dir(checked_path(root, &ticket.path)?).with_context(|| {
        format!(
            "Could not delete {}. Only an empty folder can be deleted.",
            ticket.path.display()
        )
    })
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn rename_dir_noclobber(source: &Path, destination: &Path) -> Result<()> {
    rename_noclobber_atomic(source, destination)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn rename_dir_noclobber(_source: &Path, _destination: &Path) -> Result<()> {
    bail!("Folder rename is only supported on Linux, macOS, and Windows");
}

#[cfg(target_os = "linux")]
fn rename_noclobber_atomic(source: &Path, destination: &Path) -> Result<()> {
    // Atomic and race-safe: std::fs::rename would overwrite an existing target.
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        source,
        rustix::fs::CWD,
        destination,
        rustix::fs::RenameFlags::NOREPLACE,
    )?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn rename_noclobber_atomic(source: &Path, destination: &Path) -> Result<()> {
    use std::ffi::{CString, c_char, c_int, c_uint};
    use std::os::unix::ffi::OsStrExt;
    // Constants from macOS <sys/fcntl.h> and <stdio.h>.
    const AT_FDCWD: c_int = -2;
    const RENAME_EXCL: c_uint = 0x0000_0004;
    unsafe extern "C" {
        fn renameatx_np(
            fromfd: c_int,
            from: *const c_char,
            tofd: c_int,
            to: *const c_char,
            flags: c_uint,
        ) -> c_int;
    }
    let src = CString::new(source.as_os_str().as_bytes())
        .context("Source path contains an interior NUL byte")?;
    let dst = CString::new(destination.as_os_str().as_bytes())
        .context("Destination path contains an interior NUL byte")?;
    let rc = unsafe { renameatx_np(AT_FDCWD, src.as_ptr(), AT_FDCWD, dst.as_ptr(), RENAME_EXCL) };
    if rc != 0 {
        Err(std::io::Error::last_os_error()).context("Could not rename path")
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn rename_noclobber_atomic(source: &Path, destination: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    unsafe extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }
    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }
    let existing = wide(source);
    let new = wide(destination);
    // Flags 0: fail if the destination exists. Do not pass MOVEFILE_REPLACE_EXISTING.
    // Works for both files and folders across NTFS, FAT32, exFAT, and network shares.
    let ok = unsafe { MoveFileExW(existing.as_ptr(), new.as_ptr(), 0) };
    if ok == 0 {
        Err(std::io::Error::last_os_error()).context("Could not rename path")
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_empty_nested_unicode_file_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("auth")).unwrap();
        let path = Path::new("auth/登录.http");
        create(dir.path(), path).unwrap();
        assert_eq!(fs::read(dir.path().join(path)).unwrap(), b"");
        fs::write(dir.path().join(path), "keep me").unwrap();
        assert!(create(dir.path(), path).is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join(path)).unwrap(),
            "keep me"
        );
    }

    #[test]
    fn rejects_traversal_reserved_paths_and_nonportable_names() {
        let dir = tempfile::tempdir().unwrap();
        for path in [
            "",
            ".",
            "..",
            "../escape.http",
            "folder/../../escape",
            ".git/config",
            ".posterman/history",
            "CON.http",
            "aux",
            "COM1.env",
            "LPT9",
            "trailing.",
            "trailing ",
            "bad:name",
            "bad\\name",
            "bad\nname",
        ] {
            assert!(
                create(dir.path(), Path::new(path)).is_err(),
                "accepted {path:?}"
            );
        }
        assert!(create(dir.path(), &dir.path().join("absolute.http")).is_err());
        assert!(create(dir.path(), Path::new("missing/new.http")).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        for name in [".git", ".posterman"] {
            let root = dir.path().join(name);
            fs::create_dir(&root).unwrap();
            assert!(create(&root, Path::new("config")).is_err());
            assert!(!root.join("config").exists());
        }
    }

    #[test]
    fn rename_preserves_bytes_and_refuses_file_and_directory_collisions() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.http"), b"GET /\r\n").unwrap();
        fs::write(dir.path().join("b.http"), "keep").unwrap();
        fs::create_dir(dir.path().join("folder")).unwrap();
        let ticket = ticket(dir.path(), Path::new("a.http")).unwrap();
        assert!(rename(dir.path(), &ticket, Path::new("b.http")).is_err());
        assert!(rename(dir.path(), &ticket, Path::new("folder")).is_err());
        rename(dir.path(), &ticket, Path::new("a.http")).unwrap();
        rename(dir.path(), &ticket, Path::new("folder/new.http")).unwrap();
        assert!(!dir.path().join("a.http").exists());
        assert_eq!(
            fs::read(dir.path().join("folder/new.http")).unwrap(),
            b"GET /\r\n"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("b.http")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn delete_only_removes_the_confirmed_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.http"), "a").unwrap();
        fs::write(dir.path().join("b.http"), "b").unwrap();
        fs::create_dir(dir.path().join("folder")).unwrap();
        assert!(ticket(dir.path(), Path::new("folder")).is_err());
        let ticket = ticket(dir.path(), Path::new("a.http")).unwrap();
        delete(dir.path(), &ticket).unwrap();
        assert!(delete(dir.path(), &ticket).is_err());
        assert_eq!(fs::read_to_string(dir.path().join("b.http")).unwrap(), "b");
        assert!(dir.path().join("folder").is_dir());
    }

    #[test]
    fn stale_confirmation_blocks_both_delete_and_rename() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.http"), "old").unwrap();
        let ticket = ticket(dir.path(), Path::new("a.http")).unwrap();
        fs::write(dir.path().join("a.http"), "external changes").unwrap();
        assert!(delete(dir.path(), &ticket).is_err());
        assert!(rename(dir.path(), &ticket, Path::new("new.http")).is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join("a.http")).unwrap(),
            "external changes"
        );
        assert!(!dir.path().join("new.http").exists());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_file_and_parent_symlinks_even_inside_workspace() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret"), "untouched").unwrap();
        fs::create_dir(dir.path().join("real")).unwrap();
        symlink(outside.path(), dir.path().join("escape")).unwrap();
        symlink(dir.path().join("real"), dir.path().join("alias")).unwrap();
        symlink(outside.path().join("secret"), dir.path().join("link.http")).unwrap();
        for path in ["escape/new.http", "alias/new.http", "link.http"] {
            assert!(create(dir.path(), Path::new(path)).is_err());
            assert!(ticket(dir.path(), Path::new(path)).is_err());
        }
        assert_eq!(
            fs::read_to_string(outside.path().join("secret")).unwrap(),
            "untouched"
        );
        assert!(!outside.path().join("new.http").exists());
    }

    #[cfg(unix)]
    #[test]
    fn rename_preserves_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.http"), "GET /\n").unwrap();
        fs::set_permissions(dir.path().join("a.http"), fs::Permissions::from_mode(0o640)).unwrap();
        let ticket = ticket(dir.path(), Path::new("a.http")).unwrap();
        rename(dir.path(), &ticket, Path::new("b.http")).unwrap();
        assert_eq!(
            fs::metadata(dir.path().join("b.http"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o640
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn atomic_rename_refuses_a_destination_created_after_preflight() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("a.http");
        let destination = dir.path().join("b.http");
        fs::write(&source, "source").unwrap();
        check_destination(dir.path(), Path::new("b.http")).unwrap();
        fs::write(&destination, "late external file").unwrap();
        assert!(rename_noclobber(&source, &destination).is_err());
        assert_eq!(fs::read_to_string(source).unwrap(), "source");
        assert_eq!(
            fs::read_to_string(destination).unwrap(),
            "late external file"
        );
    }

    #[test]
    fn creates_one_folder_in_an_existing_parent() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("auth")).unwrap();
        create_dir(dir.path(), Path::new("auth/nested")).unwrap();
        assert!(dir.path().join("auth/nested").is_dir());
        assert!(create_dir(dir.path(), Path::new("auth/nested")).is_err());
        assert!(create_dir(dir.path(), Path::new("missing/nested")).is_err());
        assert!(!dir.path().join("missing").exists());
    }

    #[test]
    fn stale_directory_ticket_rejects_a_refilled_folder() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("folder")).unwrap();
        fs::write(dir.path().join("folder/a.txt"), "a").unwrap();
        let ticket = dir_ticket(dir.path(), Path::new("folder")).unwrap();
        fs::remove_file(dir.path().join("folder/a.txt")).unwrap();
        fs::write(dir.path().join("folder/b.txt"), "refilled").unwrap();
        assert!(delete_dir(dir.path(), &ticket).is_err());
        assert!(rename_dir(dir.path(), &ticket, Path::new("moved")).is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join("folder/b.txt")).unwrap(),
            "refilled"
        );
        assert!(!dir.path().join("moved").exists());
        assert!(dir.path().join("folder").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn same_name_refill_changes_inode_and_rejects_the_ticket() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("folder")).unwrap();
        fs::write(dir.path().join("folder/a.txt"), "old").unwrap();
        let ticket = dir_ticket(dir.path(), Path::new("folder")).unwrap();
        fs::remove_file(dir.path().join("folder/a.txt")).unwrap();
        fs::write(dir.path().join("folder/a.txt"), "new").unwrap();
        assert!(delete_dir(dir.path(), &ticket).is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join("folder/a.txt")).unwrap(),
            "new"
        );
    }

    #[test]
    fn delete_dir_removes_only_an_empty_folder() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("empty")).unwrap();
        fs::create_dir(dir.path().join("full")).unwrap();
        fs::write(dir.path().join("full/a.txt"), "keep").unwrap();
        let empty = dir_ticket(dir.path(), Path::new("empty")).unwrap();
        delete_dir(dir.path(), &empty).unwrap();
        assert!(!dir.path().join("empty").exists());
        let full = dir_ticket(dir.path(), Path::new("full")).unwrap();
        assert!(delete_dir(dir.path(), &full).is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join("full/a.txt")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn rename_dir_refuses_moving_into_itself() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("folder/child")).unwrap();
        let ticket = dir_ticket(dir.path(), Path::new("folder")).unwrap();
        assert!(rename_dir(dir.path(), &ticket, Path::new("folder/child")).is_err());
        assert!(rename_dir(dir.path(), &ticket, Path::new("folder/child/inner")).is_err());
        assert!(dir.path().join("folder/child").is_dir());
        rename_dir(dir.path(), &ticket, Path::new("renamed")).unwrap();
        assert!(dir.path().join("renamed/child").is_dir());
        assert!(!dir.path().join("folder").exists());
    }

    #[cfg(unix)]
    #[test]
    fn directory_ticket_rejects_symlinks() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("real")).unwrap();
        symlink(outside.path(), dir.path().join("escape")).unwrap();
        assert!(dir_ticket(dir.path(), Path::new("escape")).is_err());
        assert!(create_dir(dir.path(), Path::new("escape/nested")).is_err());
        assert!(!outside.path().join("nested").exists());
    }

    #[test]
    fn write_new_batch_creates_missing_parents_and_blocks_collisions_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("petstore")).unwrap();
        fs::write(dir.path().join("petstore/pets.http"), "existing").unwrap();

        // Collision on the second file blocks the entire batch before writing anything.
        let batch = [
            (Path::new("petstore/store.http"), "GET /store\n"),
            (Path::new("petstore/pets.http"), "GET /pets\n"),
            (Path::new("env/petstore.env"), "baseUrl=http://localhost\n"),
        ];
        assert!(write_new_batch(dir.path(), &batch).is_err());
        assert!(!dir.path().join("petstore/store.http").exists());
        assert!(!dir.path().join("env").exists());
        assert_eq!(
            fs::read_to_string(dir.path().join("petstore/pets.http")).unwrap(),
            "existing"
        );

        // Non-colliding batch creates missing parents (nested + env/) and writes all files.
        let ok_batch = [
            (Path::new("api/v1/users.http"), "GET /users\n"),
            (Path::new("env/api.env"), "baseUrl=http://localhost\n"),
        ];
        write_new_batch(dir.path(), &ok_batch).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("api/v1/users.http")).unwrap(),
            "GET /users\n"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("env/api.env")).unwrap(),
            "baseUrl=http://localhost\n"
        );
    }

    #[test]
    fn write_new_batch_rejects_traversal_reserved_and_duplicate_paths() {
        let dir = tempfile::tempdir().unwrap();
        for bad in [
            "../escape/a.http",
            ".git/hooks/a.http",
            ".posterman/a.http",
            "api/CON.http",
        ] {
            let errs = validate_new_batch(dir.path(), &[Path::new(bad)]);
            assert_eq!(errs.len(), 1, "expected error for {bad}");
        }
        let dup = validate_new_batch(
            dir.path(),
            &[Path::new("api/Users.http"), Path::new("api/users.http")],
        );
        assert_eq!(dup.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn write_new_batch_rejects_symlink_parents() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        symlink(outside.path(), dir.path().join("escape")).unwrap();
        let batch = [(Path::new("escape/sub/pets.http"), "GET /pets\n")];
        assert!(write_new_batch(dir.path(), &batch).is_err());
        assert!(!outside.path().join("sub").exists());
    }

    #[test]
    fn validate_new_batch_rejects_file_vs_parent_dir_conflicts_without_partial_writes() {
        let dir = tempfile::tempdir().unwrap();

        // File before nested child under same prefix.
        let forward = [
            (Path::new("a/b"), "file"),
            (Path::new("a/b/c.http"), "GET /\n"),
        ];
        assert!(write_new_batch(dir.path(), &forward).is_err());
        assert!(!dir.path().join("a").exists());

        // Nested child before file at ancestor prefix (case-insensitive).
        let reverse = [
            (Path::new("a/B/c.http"), "GET /\n"),
            (Path::new("a/b"), "file"),
        ];
        assert!(write_new_batch(dir.path(), &reverse).is_err());
        assert!(!dir.path().join("a").exists());

        // Error messages use workspace-relative paths and do not leak absolute root paths.
        fs::write(dir.path().join("existing.http"), "keep").unwrap();
        let err = format!(
            "{:#}",
            check_new_file_with_parents(dir.path(), Path::new("existing.http")).unwrap_err()
        );
        assert!(err.contains("existing.http"), "{err}");
        assert!(
            !err.contains(&dir.path().display().to_string()),
            "error leaked absolute workspace path: {err}"
        );
    }
}
