//! Pre-request and post-response scripting support.
//!
//! Engine-neutral types live here unconditionally so `posterman-core` builds and tests
//! its data model without a C toolchain. The QuickJS runtime backend (`js`) is gated
//! behind `#[cfg(feature = "scripting")]`.

pub mod discover;
#[cfg(feature = "scripting")]
pub mod js;

use std::{fmt, path::PathBuf, time::Duration};

pub const DEFAULT_MEMORY_BYTES: usize = 64 * 1024 * 1024;
pub const MIN_MEMORY_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_MEMORY_BYTES: usize = DEFAULT_MEMORY_BYTES;

pub const DEFAULT_STACK_BYTES: usize = 256 * 1024;

pub const DEFAULT_TIMEOUT_MS: u64 = 2_000;
pub const MIN_TIMEOUT_MS: u64 = 50;
pub const MAX_TIMEOUT_MS: u64 = DEFAULT_TIMEOUT_MS;

/// Resource limits applied to each script runtime / hook invocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptLimits {
    pub memory_bytes: usize,
    pub stack_bytes: usize,
    pub timeout: Duration,
}

impl Default for ScriptLimits {
    fn default() -> Self {
        Self {
            memory_bytes: DEFAULT_MEMORY_BYTES,
            stack_bytes: DEFAULT_STACK_BYTES,
            timeout: Duration::from_millis(DEFAULT_TIMEOUT_MS),
        }
    }
}

/// Discovered sidecar script source and parsed resource limits.
/// Carries plain source text (not a live runtime) so it can cross thread boundaries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptPlan {
    /// Workspace-relative path to the `<file>.http.js` sidecar.
    pub path: PathBuf,
    pub source: String,
    pub limits: ScriptLimits,
}

impl ScriptPlan {
    pub fn posix_path(&self) -> String {
        crate::fs_safe::format_posix_path(&self.path)
    }
}

/// Source location inside a workspace-relative script file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptLocation {
    /// Workspace-relative POSIX path (e.g. `api/users.http.js`).
    pub file: String,
    /// 1-based source line number.
    pub line: usize,
}

impl fmt::Display for ScriptLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.file, self.line)
    }
}

/// Classification of errors produced while parsing or running a script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptErrorKind {
    Syntax,
    Runtime,
    /// Best-effort hook timeout. QuickJS invokes its interrupt handler every 10,000
    /// interpreter loop jumps (not every bytecode op), so a loop body calling an
    /// expensive native builtin such as `JSON.parse` on a large document delays the
    /// first check to ~5,000 iterations.
    Timeout,
    Cancelled,
    OutOfMemory,
    StackOverflow,
}

/// Structured error returned from script evaluation or hook execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptError {
    pub kind: ScriptErrorKind,
    pub message: String,
    pub location: Option<ScriptLocation>,
}

impl ScriptError {
    pub fn new(kind: ScriptErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            location: None,
        }
    }

    pub fn with_location(mut self, location: Option<ScriptLocation>) -> Self {
        self.location = location;
        self
    }
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(loc) = &self.location {
            write!(f, "{} ({loc})", self.message)
        } else {
            f.write_str(&self.message)
        }
    }
}

impl std::error::Error for ScriptError {}
