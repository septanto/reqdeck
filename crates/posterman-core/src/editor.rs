use anyhow::{Context, Result, bail};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

fn next_buffer_revision() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum SyntaxKind {
    Http,
    Env,
    #[default]
    Plain,
}

impl SyntaxKind {
    pub fn for_path(path: &Path) -> Self {
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("http"))
        {
            Self::Http
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("env"))
            || path.file_name().is_some_and(|name| name == ".env.local")
        {
            Self::Env
        } else {
            Self::Plain
        }
    }
}

/// The only editor buffer. Its path is always relative to the workspace.
pub struct EditorBuffer {
    pub path: PathBuf,
    pub text: String,
    saved_text: String,
    original_bytes: Vec<u8>,
    endings: Vec<&'static str>,
    preferred_ending: &'static str,
    bom: bool,
    revision: u64,
    dirty_cached: bool,
}

impl EditorBuffer {
    pub fn load(root: &Path, relative: &Path) -> Result<Self> {
        let path = checked_path(root, relative)?;
        let metadata = fs::metadata(&path)?;
        if !metadata.is_file() || metadata.len() > 8 * 1024 * 1024 {
            bail!("Only text files up to 8 MiB can be edited");
        }
        let original_bytes =
            fs::read(&path).with_context(|| format!("Could not read {}", relative.display()))?;
        let source = std::str::from_utf8(&original_bytes).context("File is not UTF-8 text")?;
        if source.contains('\0') {
            bail!("Binary files cannot be edited");
        }
        let bom = source.starts_with('\u{feff}');
        let source = source.strip_prefix('\u{feff}').unwrap_or(source);
        let endings: Vec<_> = source
            .match_indices('\n')
            .map(|(i, _)| {
                if i > 0 && source.as_bytes()[i - 1] == b'\r' {
                    "\r\n"
                } else {
                    "\n"
                }
            })
            .collect();
        let crlf_count = endings.iter().filter(|&&ending| ending == "\r\n").count();
        let preferred_ending = if crlf_count > endings.len() / 2 {
            "\r\n"
        } else {
            "\n"
        };
        let text = source.replace("\r\n", "\n");
        Ok(Self {
            path: relative.to_path_buf(),
            saved_text: text.clone(),
            text,
            original_bytes,
            endings,
            preferred_ending,
            bom,
            revision: next_buffer_revision(),
            dirty_cached: false,
        })
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Record that `self.text` was modified, advancing the monotonic revision counter
    /// and refreshing the cached dirty flag.
    pub fn mark_modified(&mut self) {
        self.revision = next_buffer_revision();
        self.dirty_cached = self.text != self.saved_text;
    }

    pub fn is_dirty_cached(&self) -> bool {
        self.dirty_cached
    }

    pub fn syntax_kind(&self) -> SyntaxKind {
        SyntaxKind::for_path(&self.path)
    }

    pub fn is_dirty(&self) -> bool {
        self.text != self.saved_text
    }

    pub fn ensure_unchanged(&self, root: &Path) -> Result<()> {
        let path = checked_path(root, &self.path)?;
        if fs::read(path).context("Could not check the current file")? != self.original_bytes {
            bail!(
                "{} changed outside Posterman. Reopen it after reviewing the changes before renaming or deleting it.",
                self.path.display()
            );
        }
        Ok(())
    }

    pub fn save(&mut self, root: &Path) -> Result<bool> {
        if !self.is_dirty() {
            return Ok(false);
        }
        let path = checked_path(root, &self.path)?;
        let disk_bytes = fs::read(&path).context("Could not read the file before saving")?;
        if disk_bytes != self.original_bytes {
            bail!(
                "{} changed outside Posterman. Your edits are kept in the buffer; save a copy elsewhere before reopening it.",
                self.path.display()
            );
        }
        let bytes = self.encoded_text();
        // Replace atomically, so a failed or interrupted write never truncates the file.
        let mut temp =
            tempfile::NamedTempFile::new_in(path.parent().context("File has no parent")?)?;
        temp.as_file()
            .set_permissions(fs::metadata(&path)?.permissions())?;
        temp.write_all(&bytes).context("Could not write the file")?;
        temp.as_file().sync_all()?;
        temp.persist(&path)
            .map_err(|error| error.error)
            .context("Could not replace the file")?;
        self.original_bytes = bytes;
        self.saved_text.clone_from(&self.text);
        self.dirty_cached = false;
        Ok(true)
    }

    fn encoded_text(&self) -> Vec<u8> {
        let mut output = String::new();
        if self.bom {
            output.push('\u{feff}');
        }
        for (i, part) in self.text.split_inclusive('\n').enumerate() {
            if let Some(line) = part.strip_suffix('\n') {
                output.push_str(line);
                output.push_str(
                    self.endings
                        .get(i)
                        .copied()
                        .unwrap_or(self.preferred_ending),
                );
            } else {
                output.push_str(part);
            }
        }
        output.into_bytes()
    }
}

fn checked_path(root: &Path, relative: &Path) -> Result<PathBuf> {
    if relative.is_absolute()
        || relative
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        bail!("Invalid workspace-relative path");
    }
    let canonical_root = root
        .canonicalize()
        .context("Workspace folder is no longer available")?;
    let path = root
        .join(relative)
        .canonicalize()
        .context("File is no longer available")?;
    if !path.starts_with(&canonical_root) {
        bail!("File is outside the workspace");
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_line_endings_bom_and_missing_final_newline() {
        for original in [
            "GET /\nHeader: old\n\nbody",
            "GET /\r\nHeader: old\r\n\r\nbody",
            "\u{feff}GET /\r\nHeader: old\n\r\nbody",
        ] {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join("test.http"), original).unwrap();
            let mut buffer = EditorBuffer::load(dir.path(), Path::new("test.http")).unwrap();
            assert!(!buffer.is_dirty());
            assert!(!buffer.save(dir.path()).unwrap());
            buffer.text = buffer.text.replace("old", "new");
            assert!(buffer.save(dir.path()).unwrap());
            assert_eq!(
                fs::read_to_string(dir.path().join("test.http")).unwrap(),
                original.replace("old", "new")
            );
            assert!(!buffer.is_dirty());
        }
    }

    #[test]
    fn new_lines_use_existing_style() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("test.http"), "GET /\r\n").unwrap();
        let mut buffer = EditorBuffer::load(dir.path(), Path::new("test.http")).unwrap();
        buffer.text.push_str("Header: new\n\n");
        buffer.save(dir.path()).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("test.http")).unwrap(),
            "GET /\r\nHeader: new\r\n\r\n"
        );
    }

    #[test]
    fn refuses_to_overwrite_external_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.http");
        fs::write(&path, "GET /old").unwrap();
        let mut buffer = EditorBuffer::load(dir.path(), Path::new("test.http")).unwrap();
        buffer.text = "GET /mine".into();
        fs::write(&path, "GET /external").unwrap();
        assert!(buffer.save(dir.path()).is_err());
        assert!(buffer.is_dirty());
        assert_eq!(fs::read_to_string(path).unwrap(), "GET /external");
    }

    #[test]
    fn rejects_binary_and_paths_outside_workspace() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("binary"), [0, 255]).unwrap();
        assert!(EditorBuffer::load(dir.path(), Path::new("binary")).is_err());
        assert!(EditorBuffer::load(dir.path(), Path::new("../escape")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn atomic_save_preserves_permissions_and_leaves_no_temporary_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.http");
        fs::write(&path, "GET /old\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let mut buffer = EditorBuffer::load(dir.path(), Path::new("test.http")).unwrap();
        buffer.text = "GET /new\n".into();
        buffer.save(dir.path()).unwrap();
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_that_escape_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("secret.http");
        fs::write(&target, "GET /secret").unwrap();
        std::os::unix::fs::symlink(target, dir.path().join("link.http")).unwrap();
        assert!(EditorBuffer::load(dir.path(), Path::new("link.http")).is_err());
    }
}
