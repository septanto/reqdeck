//! The `<file>.http.js` sidecar kept open next to its `.http` file.

use super::{
    discover::MAX_SCRIPT_BYTES,
    hooks::{HookLookup, HookMap, HookSlot, HookText},
    source_fingerprint,
};
use crate::editor::{EditorBuffer, PendingSave};
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

/// An open sidecar and the position of its hooks.
pub struct PairedScript {
    buffer: EditorBuffer,
    hooks: HookMap,
    fingerprint: u64,
    save_error: Option<String>,
}

/// A sidecar that exists but could not be opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairedScriptError {
    pub path: PathBuf,
    pub message: String,
}

impl PairedScript {
    pub(crate) fn load_optional(
        root: &Path,
        path: &Path,
    ) -> Option<std::result::Result<Self, PairedScriptError>> {
        match EditorBuffer::load_bounded_optional(
            root,
            path,
            MAX_SCRIPT_BYTES,
            "1 MiB script file limit",
        ) {
            Ok(None) => None,
            Ok(Some(buffer)) => Some(Ok(Self::new(buffer))),
            Err(error) => Some(Err(PairedScriptError {
                path: path.to_path_buf(),
                message: format!("{error:#}"),
            })),
        }
    }

    fn new(buffer: EditorBuffer) -> Self {
        Self {
            hooks: HookMap::new(&buffer),
            fingerprint: source_fingerprint(buffer.text()),
            save_error: None,
            buffer,
        }
    }

    pub fn buffer(&self) -> &EditorBuffer {
        &self.buffer
    }

    pub fn hooks(&self) -> &HookMap {
        &self.hooks
    }

    /// [`source_fingerprint`] of the current text.
    pub fn fingerprint(&self) -> u64 {
        self.fingerprint
    }

    /// Why the last save failed, while the edits are still unsaved.
    pub fn save_error(&self) -> Option<&str> {
        self.save_error
            .as_deref()
            .filter(|_| self.buffer.is_dirty())
    }

    /// Remember whether a save succeeded, for [`Self::save_error`].
    pub(crate) fn record_save<T>(&mut self, result: &Result<T>) {
        self.save_error = result.as_ref().err().map(|error| format!("{error:#}"));
    }

    /// Replace the body of an existing hook. See [`HookMap::set_body`].
    pub fn set_hook_body(&mut self, id: &str, slot: HookSlot, body: &str) -> Result<bool> {
        let changed = self.hooks.set_body(&mut self.buffer, id, slot, body)?;
        if changed {
            self.fingerprint = source_fingerprint(self.buffer.text());
            if !self.buffer.is_dirty() {
                self.save_error = None;
            }
        }
        Ok(changed)
    }

    /// Add a hook that doesn't exist yet, holding `content`. See [`HookMap::insert_hook`].
    pub fn create_hook(&mut self, id: &str, slot: HookSlot, content: &str) -> Result<()> {
        self.hooks.insert_hook(&mut self.buffer, id, slot)?;
        if let HookLookup::Found { body, .. } = self.hooks.lookup(id, slot) {
            let body = HookText::new(self.buffer.text(), &body).edit(content);
            self.hooks.set_body(&mut self.buffer, id, slot, &body)?;
        }
        self.fingerprint = source_fingerprint(self.buffer.text());
        if !self.buffer.is_dirty() {
            self.save_error = None;
        }
        Ok(())
    }

    /// Change the id a request's hooks are registered for. See [`HookMap::rename_request`].
    pub fn rename_request(&mut self, old: &str, new: &str) -> Result<()> {
        if self.hooks.rename_request(&mut self.buffer, old, new)? {
            self.fingerprint = source_fingerprint(self.buffer.text());
            if !self.buffer.is_dirty() {
                self.save_error = None;
            }
        }
        Ok(())
    }

    pub(crate) fn prepare_save(&self, root: &Path) -> Result<Option<PendingSave>> {
        let pending = self.buffer.prepare_save(root)?;
        if pending
            .as_ref()
            .is_some_and(|pending| pending.len() as u64 > MAX_SCRIPT_BYTES)
        {
            bail!(
                "{} exceeds the 1 MiB script file limit. Your edits are kept; shorten the script before saving.",
                self.buffer.path().display()
            );
        }
        Ok(pending)
    }

    pub(crate) fn commit_save(&mut self, pending: PendingSave) -> Result<()> {
        self.buffer.commit_save(pending)
    }
}
