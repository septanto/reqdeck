use crate::fs_safe;
use anyhow::{Context, Result, bail};
use std::{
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
    Js,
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
            || path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| {
                    name.eq_ignore_ascii_case(".env")
                        || name
                            .get(..5)
                            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(".env."))
                })
        {
            Self::Env
        } else if path.extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("js")
                || ext.eq_ignore_ascii_case("mjs")
                || ext.eq_ignore_ascii_case("cjs")
        }) {
            Self::Js
        } else {
            Self::Plain
        }
    }
}

/// Return the character index (0-based) where `target_line` (0-based) starts in `text`.
/// If `target_line` is past the end of `text`, returns `text.chars().count()`.
pub fn line_start_char_index(text: &str, target_line: usize) -> usize {
    if target_line == 0 {
        return 0;
    }
    let mut line = 0usize;
    let mut chars = 0usize;
    for ch in text.chars() {
        chars += 1;
        if ch == '\n' {
            line += 1;
            if line == target_line {
                return chars;
            }
        }
    }
    chars
}

/// The only editor buffer. Its path is always relative to the workspace.
pub struct EditorBuffer {
    path: PathBuf,
    text: String,
    saved_text: String,
    original_bytes: Vec<u8>,
    /// `None` when every line ends with `preferred_ending`.
    mixed_endings: Option<MixedEndings>,
    preferred_ending: &'static str,
    bom: bool,
    in_memory: bool,
    revision: u64,
    dirty_cached: bool,
}

/// Line endings of a file that mixes LF and CRLF, one entry per `\n` in the text.
struct MixedEndings {
    current: Vec<&'static str>,
    /// Endings of `saved_text`.
    saved: Vec<&'static str>,
}

impl MixedEndings {
    /// Match `current` to `new` after an edit of `old` that left the first `prefix` and last
    /// `suffix` bytes alone. Lines outside the edit keep their endings.
    fn realign(
        &mut self,
        old: &str,
        new: &str,
        prefix: usize,
        suffix: usize,
        preferred: &'static str,
    ) {
        let (old, new) = (old.as_bytes(), new.as_bytes());
        // Narrow the edit to the bytes that really differ.
        let limit = old.len().min(new.len());
        let prefix = prefix
            + old[prefix..limit - suffix]
                .iter()
                .zip(&new[prefix..limit - suffix])
                .take_while(|(a, b)| a == b)
                .count();
        let suffix = suffix
            + old[..old.len() - suffix]
                .iter()
                .rev()
                .zip(new[..new.len() - suffix].iter().rev())
                .take(limit - suffix - prefix)
                .take_while(|(a, b)| a == b)
                .count();
        let newlines = |bytes: &[u8]| bytes.iter().filter(|&&b| b == b'\n').count();
        let head = newlines(&old[..prefix]);
        let tail = self.current.len() - newlines(&old[old.len() - suffix..]);
        let added = newlines(&new[prefix..new.len() - suffix]);
        let edited: Vec<_> = (head..head + added)
            .map(|i| {
                let old_ending = self.current[..tail].get(i);
                old_ending.copied().unwrap_or(preferred)
            })
            .collect();
        self.current.splice(head..tail, edited);
    }
}

/// Encoded file contents that passed every check in [`EditorBuffer::prepare_save`].
pub(crate) struct PendingSave {
    path: PathBuf,
    bytes: Vec<u8>,
}

impl PendingSave {
    pub(crate) fn len(&self) -> usize {
        self.bytes.len()
    }
}

impl EditorBuffer {
    pub fn load(root: &Path, relative: &Path) -> Result<Self> {
        Self::load_bounded(
            root,
            relative,
            fs_safe::MAX_TEXT_FILE_BYTES,
            "8 MiB editable text file limit",
        )
    }

    pub(crate) fn load_bounded(
        root: &Path,
        relative: &Path,
        max_bytes: u64,
        limit_label: &str,
    ) -> Result<Self> {
        let original_bytes = fs_safe::read_workspace_bytes_bounded(
            root,
            relative,
            max_bytes,
            &relative.display().to_string(),
            limit_label,
        )?;
        Self::from_original_bytes(relative, original_bytes)
    }

    pub(crate) fn load_bounded_optional(
        root: &Path,
        relative: &Path,
        max_bytes: u64,
        limit_label: &str,
    ) -> Result<Option<Self>> {
        let Some(original_bytes) = fs_safe::read_workspace_bytes_bounded_optional(
            root,
            relative,
            max_bytes,
            &relative.display().to_string(),
            limit_label,
        )?
        else {
            return Ok(None);
        };
        Self::from_original_bytes(relative, original_bytes).map(Some)
    }

    fn from_original_bytes(relative: &Path, original_bytes: Vec<u8>) -> Result<Self> {
        let source = std::str::from_utf8(&original_bytes).context("File is not UTF-8 text")?;
        if source.contains('\0') {
            bail!("Binary files cannot be edited");
        }
        let (bom_len, source) = crate::split_utf8_bom(source);
        let bom = bom_len > 0;
        let mut total_newlines = 0usize;
        let mut crlf_count = 0usize;
        for (i, _) in source.match_indices('\n') {
            total_newlines += 1;
            if i > 0 && source.as_bytes()[i - 1] == b'\r' {
                crlf_count += 1;
            }
        }
        let preferred_ending = if crlf_count > total_newlines / 2 {
            "\r\n"
        } else {
            "\n"
        };
        let mixed_endings = (crlf_count > 0 && crlf_count < total_newlines).then(|| {
            let endings: Vec<&'static str> = source
                .match_indices('\n')
                .map(|(i, _)| {
                    if i > 0 && source.as_bytes()[i - 1] == b'\r' {
                        "\r\n"
                    } else {
                        "\n"
                    }
                })
                .collect();
            MixedEndings {
                current: endings.clone(),
                saved: endings,
            }
        });
        let text = if crlf_count > 0 {
            source.replace("\r\n", "\n")
        } else {
            source.to_owned()
        };
        Ok(Self {
            path: relative.to_path_buf(),
            saved_text: text.clone(),
            text,
            original_bytes,
            mixed_endings,
            preferred_ending,
            bom,
            in_memory: false,
            revision: next_buffer_revision(),
            dirty_cached: false,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn set_path(&mut self, path: PathBuf) {
        self.path = path;
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Mutate the buffer text in place and record the modification.
    pub fn edit_text<R>(&mut self, f: impl FnOnce(&mut String) -> R) -> R {
        let old = self.text_before_edit();
        let result = f(&mut self.text);
        self.mark_modified(old.as_deref(), 0, 0);
        result
    }

    /// Mutate the buffer text in place and record the modification only when the closure
    /// reports `changed == true`. Passes `&Path` so callers can read the buffer path without
    /// cloning while mutating text.
    pub fn edit_text_if_changed<R>(
        &mut self,
        f: impl FnOnce(&Path, &mut String) -> (R, bool),
    ) -> R {
        let old = self.text_before_edit();
        let (result, changed) = f(&self.path, &mut self.text);
        if changed {
            self.mark_modified(old.as_deref(), 0, 0);
        }
        result
    }

    /// Replace `range` (UTF-8 byte offsets on char boundaries) with `replacement`.
    /// Returns `true` and advances `revision` when the buffer text actually changed.
    pub fn replace_byte_range(&mut self, range: std::ops::Range<usize>, replacement: &str) -> bool {
        assert!(
            range.start <= range.end && range.end <= self.text.len(),
            "byte range {range:?} out of bounds for len {}",
            self.text.len()
        );
        assert!(
            self.text.is_char_boundary(range.start) && self.text.is_char_boundary(range.end),
            "byte range {range:?} not on UTF-8 char boundaries"
        );
        if &self.text[range.clone()] == replacement {
            return false;
        }
        let old = self.text_before_edit();
        let (prefix, suffix) = (range.start, self.text.len() - range.end);
        self.text.replace_range(range, replacement);
        self.mark_modified(old.as_deref(), prefix, suffix);
        true
    }

    #[cfg(test)]
    pub(crate) fn from_str_for_test(path: impl Into<PathBuf>, text: impl Into<String>) -> Self {
        Self::in_memory(path, text)
    }

    /// Buffer over `text` that has no file of its own, for showing part of a document in the
    /// code editor. `path` only selects the syntax. Never save it.
    pub fn in_memory(path: impl Into<PathBuf>, text: impl Into<String>) -> Self {
        let text = text.into();
        let original_bytes = text.as_bytes().to_vec();
        Self {
            path: path.into(),
            saved_text: text.clone(),
            text,
            original_bytes,
            mixed_endings: None,
            preferred_ending: "\n",
            bom: false,
            in_memory: true,
            revision: next_buffer_revision(),
            dirty_cached: false,
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Copy of the text, needed only to keep track of mixed line endings through an edit.
    fn text_before_edit(&self) -> Option<String> {
        self.mixed_endings.is_some().then(|| self.text.clone())
    }

    /// Record that `self.text` was modified, advancing the monotonic revision counter
    /// and refreshing the cached dirty flag. The edit left the first `prefix` and last `suffix`
    /// bytes of `old` alone.
    fn mark_modified(&mut self, old: Option<&str>, prefix: usize, suffix: usize) {
        self.revision = next_buffer_revision();
        self.dirty_cached = self.text != self.saved_text;
        if let (Some(endings), Some(old)) = (&mut self.mixed_endings, old) {
            if self.dirty_cached {
                endings.realign(old, &self.text, prefix, suffix, self.preferred_ending);
            } else {
                endings.current.clone_from(&endings.saved);
            }
        }
    }

    pub fn syntax_kind(&self) -> SyntaxKind {
        SyntaxKind::for_path(&self.path)
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty_cached
    }

    pub fn ensure_unchanged(&self, root: &Path) -> Result<()> {
        if self.in_memory {
            bail!("In-memory buffers cannot be verified against disk");
        }
        let disk_bytes = fs_safe::read_workspace_bytes_bounded(
            root,
            &self.path,
            fs_safe::MAX_TEXT_FILE_BYTES,
            &self.path.display().to_string(),
            "8 MiB editor limit",
        )?;
        if disk_bytes != self.original_bytes {
            bail!(
                "{} changed outside ReqDeck. Reopen it after reviewing the changes before renaming or deleting it.",
                self.path.display()
            );
        }
        Ok(())
    }

    pub fn save(&mut self, root: &Path) -> Result<bool> {
        match self.prepare_save(root)? {
            Some(pending) => self.commit_save(pending).map(|()| true),
            None => Ok(false),
        }
    }

    /// Whether `other` was loaded from or last saved as exactly the same bytes.
    pub(crate) fn same_file_contents(&self, other: &Self) -> bool {
        self.original_bytes == other.original_bytes
    }

    /// Run every check a save needs without writing anything, so several buffers can be
    /// checked before the first one is written. Returns `None` when nothing changed.
    pub(crate) fn prepare_save(&self, root: &Path) -> Result<Option<PendingSave>> {
        if self.in_memory {
            bail!("In-memory buffers cannot be saved");
        }
        if !self.is_dirty() {
            return Ok(None);
        }
        if self.text.contains('\0') {
            bail!("Binary files cannot be edited");
        }
        let path = fs_safe::resolve_existing_in_workspace(root, &self.path)?;
        let disk_bytes = fs_safe::read_bytes_bounded_no_follow(
            &path,
            fs_safe::MAX_TEXT_FILE_BYTES,
            &self.path.display().to_string(),
            "8 MiB editor limit",
        )?;
        if disk_bytes != self.original_bytes {
            bail!(
                "{} changed outside ReqDeck. Your edits are kept in the buffer; save a copy elsewhere before reopening it.",
                self.path.display()
            );
        }
        let bytes = self.encoded_text();
        if bytes.len() as u64 > fs_safe::MAX_TEXT_FILE_BYTES {
            bail!(
                "{} exceeds the 8 MiB editor limit. Your edits are kept in the buffer; trim the file before saving.",
                self.path.display()
            );
        }
        Ok(Some(PendingSave { path, bytes }))
    }

    /// Write a save checked by [`Self::prepare_save`] on this unmodified buffer.
    pub(crate) fn commit_save(&mut self, pending: PendingSave) -> Result<()> {
        // Replace atomically, so a failed or interrupted write never truncates the file.
        fs_safe::write_atomic(&pending.path, &pending.bytes, true)
            .with_context(|| format!("Could not save {}", self.path.display()))?;
        self.original_bytes = pending.bytes;
        self.saved_text.clone_from(&self.text);
        if let Some(endings) = &mut self.mixed_endings {
            endings.saved.clone_from(&endings.current);
        }
        self.dirty_cached = false;
        Ok(())
    }

    fn encoded_text(&self) -> Vec<u8> {
        let extra = usize::from(self.bom) * crate::UTF8_BOM.len_utf8();
        let mut output = String::with_capacity(self.text.len() + extra);
        if self.bom {
            output.push(crate::UTF8_BOM);
        }
        for (i, part) in self.text.split_inclusive('\n').enumerate() {
            if let Some(line) = part.strip_suffix('\n') {
                output.push_str(line);
                output.push_str(
                    self.mixed_endings
                        .as_ref()
                        .map_or(self.preferred_ending, |endings| endings.current[i]),
                );
            } else {
                output.push_str(part);
            }
        }
        output.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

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
            let replaced = buffer.text().replace("old", "new");
            buffer.edit_text(|t| *t = replaced);
            assert!(buffer.save(dir.path()).unwrap());
            assert_eq!(
                fs::read_to_string(dir.path().join("test.http")).unwrap(),
                original.replace("old", "new")
            );
            assert!(!buffer.is_dirty());
        }
    }

    #[test]
    fn mixed_line_endings_stay_with_their_lines() {
        let original = "a\r\nb\nc\r\nd\r\ne\n";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.http");
        fs::write(&path, original).unwrap();
        let mut buffer = EditorBuffer::load(dir.path(), Path::new("test.http")).unwrap();

        // Whichever way the text is edited, only the touched line changes.
        buffer.replace_byte_range(1..1, "\nnew");
        assert_eq!(buffer.encoded_text(), b"a\r\nnew\r\nb\nc\r\nd\r\ne\n");
        buffer.edit_text(|text| *text = text.replace("b\n", ""));
        assert_eq!(buffer.encoded_text(), b"a\r\nnew\r\nc\r\nd\r\ne\n");

        // Undoing every edit restores the file exactly.
        buffer.edit_text(|text| *text = original.replace("\r\n", "\n"));
        assert!(!buffer.is_dirty());
        assert_eq!(buffer.encoded_text(), original.as_bytes());

        buffer.replace_byte_range(0..2, "");
        buffer.save(dir.path()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"b\nc\r\nd\r\ne\n");
        buffer.replace_byte_range(0..0, "x");
        buffer.save(dir.path()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"xb\nc\r\nd\r\ne\n");
    }

    #[test]
    fn new_lines_use_existing_style() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("test.http"), "GET /\r\n").unwrap();
        let mut buffer = EditorBuffer::load(dir.path(), Path::new("test.http")).unwrap();
        buffer.edit_text(|t| t.push_str("Header: new\n\n"));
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
        buffer.edit_text(|t| *t = "GET /mine".into());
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

    #[test]
    fn rejects_saving_nul_bytes_and_preserves_bare_cr_before_crlf() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.http");
        fs::write(&path, "GET /\r\r\nHeader: old\r\n").unwrap();
        let mut buffer = EditorBuffer::load(dir.path(), Path::new("test.http")).unwrap();
        let replaced = buffer.text().replace("old", "new");
        buffer.edit_text(|t| *t = replaced);
        assert!(buffer.save(dir.path()).unwrap());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "GET /\r\r\nHeader: new\r\n"
        );

        buffer.edit_text(|t| *t = "GET /\0bad".into());
        assert!(buffer.save(dir.path()).is_err());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "GET /\r\r\nHeader: new\r\n"
        );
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
        buffer.edit_text(|t| *t = "GET /new\n".into());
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

    #[test]
    fn syntax_kind_for_path_classifies_workspace_files() {
        assert_eq!(
            SyntaxKind::for_path(Path::new("api/users.http")),
            SyntaxKind::Http
        );
        assert_eq!(SyntaxKind::for_path(Path::new(".env")), SyntaxKind::Env);
        assert_eq!(
            SyntaxKind::for_path(Path::new(".env.local")),
            SyntaxKind::Env
        );
        assert_eq!(
            SyntaxKind::for_path(Path::new(".env.example")),
            SyntaxKind::Env
        );
        assert_eq!(
            SyntaxKind::for_path(Path::new("env/prod.env")),
            SyntaxKind::Env
        );
        assert_eq!(
            SyntaxKind::for_path(Path::new("api/users.http.js")),
            SyntaxKind::Js
        );
        assert_eq!(
            SyntaxKind::for_path(Path::new("helper.mjs")),
            SyntaxKind::Js
        );
        assert_eq!(
            SyntaxKind::for_path(Path::new("README.md")),
            SyntaxKind::Plain
        );
    }

    #[test]
    fn line_start_char_index_handles_ascii_and_unicode() {
        let text = "héllo\n世界\nend";
        assert_eq!(line_start_char_index(text, 0), 0);
        assert_eq!(line_start_char_index(text, 1), 6);
        assert_eq!(line_start_char_index(text, 2), 9);
        assert_eq!(line_start_char_index(text, 99), 12);
    }

    #[test]
    fn rejects_saving_past_editor_size_limit_without_lockout() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.http");
        fs::write(&path, "\u{feff}GET /ok\r\n").unwrap();

        let mut buffer = EditorBuffer::load(dir.path(), Path::new("big.http")).unwrap();
        // Exact 8 MiB in memory becomes >8 MiB once the UTF-8 BOM (3 bytes) is encoded.
        buffer.edit_text(|t| *t = "a".repeat(fs_safe::MAX_TEXT_FILE_BYTES as usize));

        let err = buffer.save(dir.path()).unwrap_err();
        assert!(
            format!("{err:#}").contains("8 MiB editor limit"),
            "unexpected error: {err:#}"
        );
        assert!(buffer.is_dirty());
        assert_eq!(fs::read_to_string(&path).unwrap(), "\u{feff}GET /ok\r\n");
        buffer.ensure_unchanged(dir.path()).unwrap();

        // Trimming back below the limit allows saving cleanly without lockout.
        buffer.edit_text(|t| *t = "GET /trimmed\n".into());
        assert!(buffer.save(dir.path()).unwrap());
        assert!(!buffer.is_dirty());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "\u{feff}GET /trimmed\r\n"
        );
    }

    #[test]
    fn is_dirty_tracks_noop_and_reverted_edits() {
        let mut buffer = EditorBuffer::from_str_for_test("a.http", "GET /a\n");
        assert!(!buffer.is_dirty());

        // No-op edit keeps dirty_cached false.
        assert!(!buffer.edit_text_if_changed(|_, _| (false, false)));
        assert!(!buffer.is_dirty());
        buffer.edit_text(|_| {});
        assert!(!buffer.is_dirty());

        // Mutating marks dirty; reverting to exact saved text clears it.
        buffer.edit_text(|t| *t = "GET /b\n".into());
        assert!(buffer.is_dirty());
        buffer.edit_text(|t| *t = "GET /a\n".into());
        assert!(!buffer.is_dirty());

        buffer.replace_byte_range(5..6, "b");
        assert!(buffer.is_dirty());
        buffer.replace_byte_range(5..6, "a");
        assert!(!buffer.is_dirty());
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        #[test]
        fn in_memory_buffer_refuses_save_and_disk_check() {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("api.http");
            std::fs::write(&file, "GET https://example.test\n").unwrap();

            let mut buf = EditorBuffer::in_memory("api.http", "GET https://example.test\n");
            buf.edit_text(|text| text.push_str("# edited\n"));
            assert!(buf.save(dir.path()).is_err());
            assert!(buf.ensure_unchanged(dir.path()).is_err());
            // Disk file remains untouched.
            assert_eq!(
                std::fs::read_to_string(&file).unwrap(),
                "GET https://example.test\n"
            );
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(64))]

            #[test]
            fn lossless_encoding_preserves_bom_mixed_endings_and_final_newline(
                bom in any::<bool>(),
                lines in prop::collection::vec(
                    ("[a-zA-Z0-9 \u{00e9}\u{1f680}]{0,16}", prop_oneof![Just("\n"), Just("\r\n")]),
                    0..8,
                ),
                trailing in "[a-zA-Z0-9 \u{00e9}\u{1f680}]{0,16}",
            ) {
                let mut raw = String::new();
                if bom {
                    raw.push('\u{feff}');
                }
                for (line, ending) in &lines {
                    raw.push_str(line);
                    raw.push_str(ending);
                }
                raw.push_str(&trailing);

                let dir = tempfile::tempdir().unwrap();
                fs::write(dir.path().join("prop.http"), raw.as_bytes()).unwrap();
                let buffer = EditorBuffer::load(dir.path(), Path::new("prop.http")).unwrap();

                prop_assert!(!buffer.is_dirty());
                prop_assert_eq!(buffer.encoded_text(), raw.as_bytes());
                prop_assert!(!buffer.text().contains("\r\n"));
            }

            #[test]
            fn edits_never_change_line_endings_elsewhere(
                before in prop::collection::vec(("[aé]{0,2}", any::<bool>()), 0..5),
                replaced in prop::collection::vec(("[aé]{0,2}", any::<bool>()), 0..4),
                after in prop::collection::vec(("[aé]{0,2}", any::<bool>()), 0..5),
                replacement in "[aé\n]{0,6}",
            ) {
                let raw = |lines: &[(String, bool)]| -> String {
                    let ending = |crlf: bool| if crlf { "\r\n" } else { "\n" };
                    lines.iter().map(|(line, crlf)| format!("{line}{}", ending(*crlf))).collect()
                };
                let (before, replaced, after) = (raw(&before), raw(&replaced), raw(&after));
                let dir = tempfile::tempdir().unwrap();
                fs::write(dir.path().join("p.http"), format!("{before}{replaced}{after}")).unwrap();
                let mut buffer = EditorBuffer::load(dir.path(), Path::new("p.http")).unwrap();

                let start = before.replace("\r\n", "\n").len();
                let end = start + replaced.replace("\r\n", "\n").len();
                buffer.replace_byte_range(start..end, &replacement);
                let encoded = String::from_utf8(buffer.encoded_text()).unwrap();
                prop_assert!(encoded.starts_with(&before) && encoded.ends_with(&after));
                let middle = &encoded[before.len()..encoded.len() - after.len()];
                prop_assert_eq!(middle.replace("\r\n", "\n"), replacement);
            }

            #[test]
            fn line_start_char_index_is_monotonic_and_bounded(
                text in "[a-z\n\u{00e9}\u{1f680}]{0,48}",
                a in 0usize..16,
                b in 0usize..16,
            ) {
                let total_chars = text.chars().count();
                let ia = line_start_char_index(&text, a);
                let ib = line_start_char_index(&text, b);
                prop_assert_eq!(line_start_char_index(&text, 0), 0);
                prop_assert!(ia <= total_chars && ib <= total_chars);
                if a <= b {
                    prop_assert!(ia <= ib);
                }
            }
        }
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::*;

    #[kani::proof]
    #[kani::unwind(6)]
    fn line_start_char_index_monotonic_and_bounded() {
        let mut bytes = [b'a'; 4];
        for slot in &mut bytes {
            if kani::any() {
                *slot = b'\n';
            }
        }
        let len: usize = kani::any();
        kani::assume(len <= bytes.len());
        // SAFETY: Every byte is either `b'a'` or `b'\n'`, both valid ASCII UTF-8.
        let text = unsafe { std::str::from_utf8_unchecked(&bytes[..len]) };

        let a: usize = kani::any();
        let b: usize = kani::any();
        kani::assume(a <= b);

        assert_eq!(line_start_char_index(text, 0), 0);
        let ia = line_start_char_index(text, a);
        let ib = line_start_char_index(text, b);
        assert!(ia <= len);
        assert!(ib <= len);
        assert!(ia <= ib);
    }
}
