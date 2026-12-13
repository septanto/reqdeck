use anyhow::{Context, Result, bail};
use std::{
    ffi::OsStr,
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

/// Maximum size for editable text files, environment files, and OpenAPI specs (8 MiB).
pub const MAX_TEXT_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Returns `true` if `name` matches a Windows reserved device name (e.g. `CON`, `NUL`, `COM1`, `LPT9`),
/// ignoring any extension after the first `.`.
pub fn is_windows_device_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                suffix.len() == 1 && matches!(suffix.as_bytes()[0], b'1'..=b'9')
            })
        })
}

/// Reject workspace roots that point inside `.git` or `.posterman` internals.
pub fn check_root_safe(root: &Path) -> Result<()> {
    if root.components().any(|part| {
        matches!(part, Component::Normal(name)
            if name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".posterman"))
    }) {
        bail!("Git internals and .posterman cache cannot be modified");
    }
    Ok(())
}

/// Validate a single workspace-relative path component for portability and safety.
pub fn check_component_name(name: &OsStr) -> Result<()> {
    let name_text = name.to_string_lossy();
    if name_text.eq_ignore_ascii_case(".git") || name_text.eq_ignore_ascii_case(".posterman") {
        bail!("Git internals and .posterman cache cannot be modified");
    }
    if is_windows_device_name(&name_text)
        || name_text.ends_with(['.', ' '])
        || name_text.chars().any(|ch| {
            ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\')
        })
    {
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

/// Resolve an existing file inside `root` without following symlinks, verifying `root` is safe
/// and `relative` is a non-empty workspace-relative path outside `.git`/`.posterman`.
pub fn resolve_existing_in_workspace(root: &Path, relative: &Path) -> Result<PathBuf> {
    check_root_safe(root)?;
    if relative.as_os_str().is_empty() || relative.is_absolute() {
        bail!("Invalid workspace-relative path");
    }
    let mut parts = Vec::new();
    for part in relative.components() {
        let Component::Normal(name) = part else {
            bail!("Invalid workspace-relative path");
        };
        if name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".posterman") {
            bail!("Git internals and .posterman cache cannot be modified");
        }
        parts.push(name);
    }
    if parts.is_empty() {
        bail!("Invalid workspace-relative path");
    }
    let canonical_root = root
        .canonicalize()
        .context("Workspace folder is no longer available")?;
    check_root_safe(&canonical_root)?;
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
    if !path.starts_with(&canonical_root) {
        bail!("{} is outside the workspace", relative.display());
    }
    Ok(path)
}

/// Resolve an optional existing regular file inside `root` without following any symlink
/// component (including workspace-internal symlinks). Returns `Ok(None)` when the file or
/// an intermediate directory does not exist, and errors on symlinks, non-regular files,
/// traversal, `.git`/`.posterman`, or nonportable names.
pub fn resolve_regular_no_symlinks(root: &Path, relative: &Path) -> Result<Option<PathBuf>> {
    check_root_safe(root)?;
    let parts = normal_components(relative)?;
    let mut path = root.to_path_buf();
    for (index, name) in parts.iter().enumerate() {
        path.push(name);
        let is_last = index + 1 == parts.len();
        match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    bail!(
                        "{} cannot be loaded through a symlink",
                        format_posix_path(relative)
                    );
                }
                if is_last {
                    if !metadata.is_file() {
                        bail!("{} is not a regular file", format_posix_path(relative));
                    }
                } else if !metadata.is_dir() {
                    bail!(
                        "Parent path of {} is not a folder",
                        format_posix_path(relative)
                    );
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("Could not inspect {}", format_posix_path(relative)));
            }
        }
    }
    Ok(Some(path))
}

/// Normalize a file reference (such as `./avatar.png` or `../fixtures/data.bin`) relative to
/// `base_file`'s parent directory inside `root`, then resolve it as an existing regular file
/// without following any symlinks.
///
/// Returns `(resolved_absolute_path, workspace_relative_path)`.
pub fn resolve_relative_file_in_workspace(
    root: &Path,
    base_file: &Path,
    reference: &str,
) -> Result<(PathBuf, PathBuf)> {
    check_root_safe(root)?;
    let trimmed = reference.trim();
    if trimmed.is_empty() {
        bail!("File reference path cannot be empty");
    }
    if trimmed.contains('\0') {
        bail!("File reference path contains a NUL byte");
    }
    let bytes = trimmed.as_bytes();
    let has_drive_prefix = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || has_drive_prefix
        || Path::new(trimmed).is_absolute()
    {
        bail!("File reference '{trimmed}' must be a workspace-relative path");
    }

    let mut stack: Vec<String> = Vec::new();
    if let Some(parent) = base_file.parent() {
        for component in parent.components() {
            match component {
                Component::Normal(name) => stack.push(name.to_string_lossy().into_owned()),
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
        if segment.eq_ignore_ascii_case(".git") || segment.eq_ignore_ascii_case(".posterman") {
            bail!("Git internals and .posterman cache cannot be read");
        }
        stack.push(segment.to_owned());
    }

    if stack.is_empty() {
        bail!("File reference '{trimmed}' does not name a file");
    }

    let relative: PathBuf = stack.iter().collect();
    let abs = resolve_existing_in_workspace(root, &relative)?;
    let metadata = fs::symlink_metadata(&abs)
        .with_context(|| format!("Could not inspect {}", format_posix_path(&relative)))?;
    if !metadata.is_file() {
        bail!("{} is not a regular file", format_posix_path(&relative));
    }
    Ok((abs, relative))
}

/// Read up to `max_bytes` from a regular file as UTF-8 text.
pub fn read_utf8_bounded(
    path: &Path,
    max_bytes: u64,
    display_name: &str,
    limit_desc: &str,
) -> Result<String> {
    let metadata = fs::metadata(path).with_context(|| format!("Could not read {display_name}"))?;
    if !metadata.is_file() {
        bail!("{display_name} is not a regular file");
    }
    if metadata.len() > max_bytes {
        bail!("{display_name} exceeds the {limit_desc}");
    }
    let file = fs::File::open(path).with_context(|| format!("Could not open {display_name}"))?;
    let mut source = String::new();
    file.take(max_bytes + 1)
        .read_to_string(&mut source)
        .with_context(|| format!("{display_name} must be UTF-8 text"))?;
    if source.len() as u64 > max_bytes {
        bail!("{display_name} exceeds the {limit_desc}");
    }
    Ok(source)
}

/// Read up to `max_bytes` raw bytes from a regular file.
pub fn read_bytes_bounded(
    path: &Path,
    max_bytes: u64,
    display_name: &str,
    limit_desc: &str,
) -> Result<Vec<u8>> {
    let metadata = fs::metadata(path).with_context(|| format!("Could not read {display_name}"))?;
    if !metadata.is_file() {
        bail!("{display_name} is not a regular file");
    }
    if metadata.len() > max_bytes {
        bail!("{display_name} exceeds the {limit_desc}");
    }
    let file = fs::File::open(path).with_context(|| format!("Could not open {display_name}"))?;
    let mut bytes = Vec::new();
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("Could not read {display_name}"))?;
    if bytes.len() as u64 > max_bytes {
        bail!("{display_name} exceeds the {limit_desc}");
    }
    Ok(bytes)
}

/// Atomically replace `path` using a sibling `NamedTempFile`, optionally preserving existing
/// file permissions. Syncs file contents before persisting so interrupted writes never truncate.
pub fn write_atomic(path: &Path, bytes: &[u8], preserve_permissions: bool) -> Result<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let mut temp =
        tempfile::NamedTempFile::new_in(parent).context("Could not create temporary file")?;
    if preserve_permissions {
        temp.as_file()
            .set_permissions(fs::metadata(path)?.permissions())?;
    }
    temp.write_all(bytes).context("Could not write file")?;
    temp.as_file().sync_all().context("Could not sync file")?;
    temp.persist(path)
        .map_err(|error| error.error)
        .context("Could not replace file")?;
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

/// Decode a persisted POSIX/portable relative path, rejecting empty, absolute, drive-prefixed,
/// NUL-containing, or parent-traversal paths.
pub fn decode_posix_relative(raw: &str) -> Option<PathBuf> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    if raw.starts_with('/') || raw.starts_with('\\') || raw.contains(':') {
        return None;
    }
    let mut path = PathBuf::new();
    for segment in raw.split(['/', '\\']) {
        if segment.is_empty() || segment == "." || segment == ".." {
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
        for bad in [
            "",
            "/",
            "/etc/passwd",
            "C:/win",
            "../up",
            "a/../b",
            "a//b",
            "a\0b",
        ] {
            assert_eq!(decode_posix_relative(bad), None, "should reject {bad:?}");
        }
    }

    #[test]
    fn resolve_existing_rejects_empty_git_posterman_and_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/config"), "[core]\n").unwrap();
        fs::create_dir_all(root.join(".posterman")).unwrap();
        fs::write(root.join(".posterman/state.json"), "{}").unwrap();
        fs::write(root.join("users.http"), "GET https://api.test\n").unwrap();

        assert!(resolve_existing_in_workspace(root, Path::new("users.http")).is_ok());
        assert!(resolve_existing_in_workspace(root, Path::new("")).is_err());
        assert!(resolve_existing_in_workspace(root, Path::new(".git/config")).is_err());
        assert!(resolve_existing_in_workspace(root, Path::new(".GIT/config")).is_err());
        assert!(resolve_existing_in_workspace(root, Path::new(".posterman/state.json")).is_err());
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
        let (_, rel) = resolve_relative_file_in_workspace(root, base, "./avatar.png").unwrap();
        assert_eq!(rel, PathBuf::from("api/users/avatar.png"));

        // Parent traversal staying inside the workspace.
        let (_, rel) =
            resolve_relative_file_in_workspace(root, base, "../../fixtures/payload.bin").unwrap();
        assert_eq!(rel, PathBuf::from("fixtures/payload.bin"));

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
            "../../fixtures",
            "../../.git/config",
            "../../.git/../fixtures/payload.bin",
            "missing.bin",
        ] {
            assert!(
                resolve_relative_file_in_workspace(root, base, bad).is_err(),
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
            assert!(resolve_relative_file_in_workspace(root, base, "./link.bin").is_err());
        }
    }
}
