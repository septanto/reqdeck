use super::{
    Values,
    parse::{parse_env, parse_env_names, scan_file_variables},
};
use crate::fs_safe;
use anyhow::{Context, Result, bail};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

const MAX_FILE_BYTES: u64 = fs_safe::MAX_TEXT_FILE_BYTES;

/// Environment discovery is independent of explorer ignores: secret files may
/// be gitignored and still be intentionally selected. Paths remain relative.
pub fn discover(root: &Path) -> Result<Vec<PathBuf>> {
    let canonical_root = fs_safe::canonical_safe_root(root)?;
    let directory = canonical_root.join("env");
    let metadata = match fs::symlink_metadata(&directory) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).context("Could not inspect env folder"),
        Ok(metadata) => metadata,
    };
    if metadata.file_type().is_symlink() {
        bail!("env cannot be opened through a symlink");
    }
    if !metadata.is_dir() {
        bail!("env must be a folder inside the workspace");
    }
    let canonical = directory
        .canonicalize()
        .context("Could not open env folder")?;
    fs_safe::check_root_safe(&canonical)?;
    if !canonical.starts_with(&canonical_root) {
        bail!("env must be a folder inside the workspace");
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(&canonical).context("Could not read env folder")? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry
                .path()
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("env"))
        {
            paths.push(Path::new("env").join(entry.file_name()));
        }
    }
    paths.sort();
    Ok(paths)
}

fn read_env_source(root: &Path, relative: &Path, optional: bool) -> Result<Option<String>> {
    let display = relative.display().to_string();
    if optional {
        fs_safe::read_workspace_utf8_optional(
            root,
            relative,
            MAX_FILE_BYTES,
            &display,
            "8 MiB environment file limit",
        )
    } else {
        fs_safe::read_workspace_utf8_bounded(
            root,
            relative,
            MAX_FILE_BYTES,
            &display,
            "8 MiB environment file limit",
        )
        .map(Some)
    }
}

pub(super) fn read_values(root: &Path, relative: &Path, optional: bool) -> Result<Values> {
    let Some(source) = read_env_source(root, relative, optional)? else {
        return Ok(Values::new());
    };
    parse_env(&source).with_context(|| format!("Invalid {}", relative.display()))
}

fn read_names(
    root: &Path,
    relative: &Path,
    optional: bool,
    out: &mut BTreeSet<String>,
) -> Result<()> {
    let Some(source) = read_env_source(root, relative, optional)? else {
        return Ok(());
    };
    parse_env_names(&source, out).with_context(|| format!("Invalid {}", relative.display()))
}

pub(super) fn process_values() -> Values {
    std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect()
}

fn extend_process_names(out: &mut BTreeSet<String>) {
    for (name, value) in std::env::vars_os() {
        if value.to_str().is_some()
            && let Ok(name) = name.into_string()
        {
            out.insert(name);
        }
    }
}

pub(crate) fn is_env_file_path(path: &Path) -> bool {
    let in_env_dir = path.parent().is_some_and(|parent| {
        #[cfg(any(windows, target_os = "macos"))]
        {
            parent.as_os_str().eq_ignore_ascii_case("env")
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            parent == Path::new("env")
        }
    });
    in_env_dir
        && path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("env"))
}

fn check_selected_path(selected: &Path) -> Result<()> {
    if !is_env_file_path(selected) {
        bail!("Invalid environment path");
    }
    Ok(())
}

pub(super) fn selected_values(root: &Path, selected: Option<&Path>) -> Result<Values> {
    let Some(selected) = selected else {
        return Ok(Values::new());
    };
    check_selected_path(selected)?;
    read_values(root, selected, false)
}

/// Names visible to interpolation, using the same layers and path checks as
/// [`super::Variables::load`]. An empty value still counts. File variables come from
/// `source`; pass an empty source for the disk and process layers only.
pub fn known_names(root: &Path, selected: Option<&Path>, source: &str) -> Result<BTreeSet<String>> {
    known_names_with_overlay(root, selected, source, std::iter::empty())
}

/// Like [`known_names`], additionally including session script overlay keys.
pub fn known_names_with_overlay<'a>(
    root: &Path,
    selected: Option<&Path>,
    source: &str,
    overlay_names: impl IntoIterator<Item = &'a str>,
) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    extend_process_names(&mut names);
    read_names(root, Path::new(".env.local"), true, &mut names)?;
    if let Some(selected) = selected {
        check_selected_path(selected)?;
        read_names(root, selected, false, &mut names)?;
    }
    for name in overlay_names {
        if !names.contains(name) {
            names.insert(name.to_owned());
        }
    }
    scan_file_variables(source, true, |name, _value| {
        if !names.contains(name) {
            names.insert(name.to_owned());
        }
    })?;
    Ok(names)
}
