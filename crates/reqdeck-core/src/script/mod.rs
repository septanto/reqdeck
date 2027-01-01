//! Pre-request and post-response scripting support.
//!
//! Engine-neutral types, sidecar discovery, and session overlay storage live here
//! unconditionally so `reqdeck-core` builds and tests its data model without a C
//! toolchain. The QuickJS runtime backend (`js`, `api`, and `spawn`) is gated behind
//! `#[cfg(feature = "scripting")]`.

#[cfg(feature = "scripting")]
pub mod api;
pub mod catalog;
pub mod complete;
pub mod diagnostics;
pub mod discover;
pub mod hooks;
pub mod hover;
#[cfg(feature = "scripting")]
pub mod js;
pub mod paired;
mod tokens;

use crate::{
    env,
    http::{self, HttpResponse},
    response_ref::ResponseCache,
    workspace::PreparedRequest,
};
use anyhow::{Context as _, Result, bail};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool, mpsc},
    time::Duration,
};

pub const DEFAULT_MEMORY_BYTES: usize = 64 * 1024 * 1024;
pub const MIN_MEMORY_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_MEMORY_BYTES: usize = DEFAULT_MEMORY_BYTES;

pub const DEFAULT_STACK_BYTES: usize = 256 * 1024;

pub const DEFAULT_TIMEOUT_MS: u64 = 2_000;
pub const MIN_TIMEOUT_MS: u64 = 50;
pub const MAX_TIMEOUT_MS: u64 = DEFAULT_TIMEOUT_MS;

/// Maximum number of entries stored in [`ScriptVars`].
pub const MAX_SCRIPT_VARS_ENTRIES: usize = 64;
/// Maximum total UTF-8 byte size (keys + values) stored in [`ScriptVars`] (1 MiB).
pub const MAX_SCRIPT_VARS_BYTES: usize = 1024 * 1024;
/// Maximum response body bytes exposed to a script via `res.text()` (8 MiB).
pub const MAX_SCRIPT_BODY_BYTES: usize = 8 * 1024 * 1024;
/// Maximum log entries retained in a single [`HookReport`].
pub const MAX_LOG_ENTRIES: usize = 256;
/// Maximum total log bytes retained in a single [`HookReport`] (64 KiB).
pub const MAX_LOG_BYTES: usize = 64 * 1024;
/// Maximum test results retained in a single [`HookReport`].
pub const MAX_TEST_ENTRIES: usize = 256;
/// Maximum total test name/error bytes retained in a single [`HookReport`] (64 KiB).
pub const MAX_TEST_BYTES: usize = 64 * 1024;
/// Maximum warnings retained in a single [`HookReport`].
pub const MAX_WARNING_ENTRIES: usize = 64;
/// Maximum total warning bytes retained in a single [`HookReport`] (16 KiB).
pub const MAX_WARNING_BYTES: usize = 16 * 1024;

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

/// Hash of a script's text that ignores a leading BOM and CRLF, so the text of an
/// [`crate::editor::EditorBuffer`] and the file it came from hash the same. Only compare
/// values from the same process.
pub fn source_fingerprint(source: &str) -> u64 {
    use std::hash::Hasher;
    let mut hasher = std::hash::DefaultHasher::new();
    for part in crate::strip_utf8_bom(source).split("\r\n") {
        hasher.write(part.as_bytes());
        hasher.write_u8(b'\n');
    }
    hasher.finish()
}

/// Send-time snapshot of variable, cache, and file metadata needed by the script worker.
#[derive(Clone, Debug)]
pub struct ScriptExecutionContext {
    pub variables: env::Variables,
    pub cached_responses: ResponseCache,
    pub known_request_ids: BTreeSet<String>,
    pub accessed_process_vars: BTreeSet<String>,
    pub environment_label: Option<String>,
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
    Assertion,
    Aborted,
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

/// Single committed mutation to the session script-variable overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverlayOp {
    Set { name: String, value: String },
    Unset { name: String },
}

/// Bounded in-memory overlay of variables set by scripts (`vars.set` / `vars.unset`).
/// Values are inserted literally during interpolation and cleared on workspace/environment switch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptVars {
    entries: BTreeMap<String, String>,
    total_bytes: usize,
}

impl ScriptVars {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    pub fn as_values(&self) -> env::Values {
        self.entries.clone()
    }

    /// Borrow the overlay as the `env::Values` map used by variable expansion.
    pub fn as_values_ref(&self) -> &env::Values {
        &self.entries
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }

    pub fn set(&mut self, name: String, value: String) -> Result<()> {
        if !env::is_valid_name(&name) {
            bail!("Invalid variable name: {name}");
        }
        if value.contains('\0') {
            bail!("Variable value cannot contain NUL bytes");
        }
        let existing_bytes = self
            .entries
            .get(&name)
            .map(|old| name.len() + old.len())
            .unwrap_or(0);
        if existing_bytes == 0 && self.entries.len() >= MAX_SCRIPT_VARS_ENTRIES {
            bail!("Script variable limit ({MAX_SCRIPT_VARS_ENTRIES} entries) exceeded");
        }
        let new_bytes = name.len().saturating_add(value.len());
        let next_total = self
            .total_bytes
            .saturating_sub(existing_bytes)
            .saturating_add(new_bytes);
        if next_total > MAX_SCRIPT_VARS_BYTES {
            bail!("Script variable storage limit (1 MiB) exceeded");
        }
        self.total_bytes = next_total;
        self.entries.insert(name, value);
        Ok(())
    }

    pub fn unset(&mut self, name: &str) -> bool {
        if let Some(old) = self.entries.remove(name) {
            self.total_bytes = self.total_bytes.saturating_sub(name.len() + old.len());
            true
        } else {
            false
        }
    }

    pub fn apply(&mut self, ops: &[OverlayOp]) -> Result<()> {
        if ops.is_empty() {
            return Ok(());
        }
        // Apply to a clone so a later op failing (entry or byte cap) never leaves the
        // session overlay partially updated.
        let mut next = self.clone();
        for op in ops {
            match op {
                OverlayOp::Set { name, value } => next.set(name.clone(), value.clone())?,
                OverlayOp::Unset { name } => {
                    next.unset(name);
                }
            }
        }
        *self = next;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookPhase {
    Load,
    BeforeEach,
    RequestBefore,
    RequestAfter,
    AfterEach,
    RequestError,
    OnError,
}

impl HookPhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Load => "load",
            Self::BeforeEach => "beforeEach",
            Self::RequestBefore => "request before",
            Self::RequestAfter => "request after",
            Self::AfterEach => "afterEach",
            Self::RequestError => "request onError",
            Self::OnError => "onError",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Log,
    Warn,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub level: LogLevel,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestResult {
    pub name: String,
    pub passed: bool,
    pub error: Option<String>,
    pub location: Option<ScriptLocation>,
    /// Hook that ran the test, or [`HookPhase::Load`] for the script's top level.
    pub phase: HookPhase,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookExecution {
    pub phase: HookPhase,
    pub elapsed: Duration,
    pub error: Option<ScriptError>,
}

/// Complete report produced by running a sidecar script around a request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookReport {
    pub script_path: Option<PathBuf>,
    /// [`source_fingerprint`] of the script that ran, to tell whether it changed since.
    pub source_fingerprint: Option<u64>,
    pub hooks: Vec<HookExecution>,
    pub logs: Vec<LogEntry>,
    pub logs_truncated: bool,
    pub tests: Vec<TestResult>,
    pub tests_truncated: bool,
    /// Passed checks that ran but are missing from `tests` because of its size limits.
    pub dropped_passed_tests: usize,
    /// Failed checks that ran but are missing from `tests` because of its size limits.
    pub dropped_failed_tests: usize,
    pub warnings: Vec<String>,
    pub warnings_truncated: bool,
    pub aborted: Option<String>,
}

impl HookReport {
    /// Passed checks, including those dropped from `tests`.
    pub fn passed_count(&self) -> usize {
        self.tests.iter().filter(|test| test.passed).count() + self.dropped_passed_tests
    }

    /// Failed checks, including those dropped from `tests`.
    pub fn failed_test_count(&self) -> usize {
        self.tests.iter().filter(|test| !test.passed).count() + self.dropped_failed_tests
    }

    /// All checks that ran, including those dropped from `tests`.
    pub fn test_count(&self) -> usize {
        self.tests.len() + self.dropped_passed_tests + self.dropped_failed_tests
    }

    pub fn has_hook_error(&self) -> bool {
        self.hooks.iter().any(|hook| hook.error.is_some())
    }

    pub fn has_failures(&self) -> bool {
        self.failed_test_count() > 0 || self.has_hook_error() || self.aborted.is_some()
    }

    pub fn approx_bytes(&self) -> usize {
        let logs: usize = self.logs.iter().map(|entry| entry.message.len()).sum();
        let tests: usize = self
            .tests
            .iter()
            .map(|t| t.name.len() + t.error.as_ref().map_or(0, String::len))
            .sum();
        let warnings: usize = self.warnings.iter().map(String::len).sum();
        let hooks: usize = self
            .hooks
            .iter()
            .map(|h| h.error.as_ref().map_or(0, |e| e.message.len()))
            .sum();
        logs + tests + warnings + hooks + self.aborted.as_ref().map_or(0, String::len)
    }

    /// Plain-text summary used by the response pane's Copy action on the Scripts tab.
    pub fn format_text(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        if let Some(path) = &self.script_path {
            let _ = writeln!(out, "Script: {}", crate::fs_safe::format_posix_path(path));
        }
        for hook in &self.hooks {
            let status = match &hook.error {
                Some(err) => format!("ERROR: {err}"),
                None => "ok".to_owned(),
            };
            let _ = writeln!(
                out,
                "[{}] ({} ms) {status}",
                hook.phase.label(),
                hook.elapsed.as_millis()
            );
        }
        if !self.warnings.is_empty() {
            out.push_str("\nWarnings:\n");
            for warning in &self.warnings {
                let _ = writeln!(out, "- {warning}");
            }
            if self.warnings_truncated {
                out.push_str("... (warnings truncated)\n");
            }
        }
        if !self.tests.is_empty() {
            out.push_str("\nTests:\n");
            for test in &self.tests {
                if test.passed {
                    let _ = writeln!(out, "PASS {}", test.name);
                } else if let Some(err) = &test.error {
                    if let Some(loc) = &test.location {
                        let _ = writeln!(out, "FAIL {}: {err} ({loc})", test.name);
                    } else {
                        let _ = writeln!(out, "FAIL {}: {err}", test.name);
                    }
                } else {
                    let _ = writeln!(out, "FAIL {}", test.name);
                }
            }
            if self.tests_truncated {
                let _ = writeln!(
                    out,
                    "... (tests truncated: {} passed and {} failed not shown)",
                    self.dropped_passed_tests, self.dropped_failed_tests
                );
            }
        }
        if !self.logs.is_empty() {
            out.push_str("\nLogs:\n");
            for entry in &self.logs {
                let prefix = match entry.level {
                    LogLevel::Log => "LOG",
                    LogLevel::Warn => "WARN",
                    LogLevel::Error => "ERROR",
                };
                let _ = writeln!(out, "[{prefix}] {}", entry.message);
            }
            if self.logs_truncated {
                out.push_str("... (logs truncated)\n");
            }
        }
        out
    }
}

/// Complete outcome sent from the script/HTTP worker back to the caller.
#[derive(Debug)]
pub struct ScriptOutcome {
    pub response: Result<HttpResponse>,
    pub report: Option<HookReport>,
    pub overlay: Vec<OverlayOp>,
    pub effective_method: String,
    pub effective_url: String,
    pub observed_secrets: env::SecretMask,
}

impl ScriptOutcome {
    /// Outcome for a request whose worker never reported back.
    pub fn without_result(message: &'static str) -> Self {
        Self {
            response: Err(anyhow::anyhow!(message)),
            report: None,
            overlay: Vec::new(),
            effective_method: String::new(),
            effective_url: String::new(),
            observed_secrets: env::SecretMask::default(),
        }
    }

    /// Outcome for a worker that disconnected without sending a result.
    pub fn worker_stopped() -> Self {
        Self::without_result("HTTP worker stopped unexpectedly")
    }
}

/// A single failed test or runtime error extracted from a [`HookReport`] for a request hook slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookFailure {
    pub message: String,
    /// 1-based script line, unless the result is stale.
    pub line: Option<usize>,
}

/// Summary of the last run of a request's `before` or `after` hook.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookResult {
    pub passed: usize,
    pub failures: Vec<HookFailure>,
    pub aborted: bool,
    /// The script changed after this run, so its line numbers no longer apply.
    pub stale: bool,
}

impl HookResult {
    pub fn from_report(
        report: &HookReport,
        slot: hooks::HookSlot,
        script_fingerprint: Option<u64>,
    ) -> Self {
        let phase = match slot {
            hooks::HookSlot::Before => HookPhase::RequestBefore,
            hooks::HookSlot::After => HookPhase::RequestAfter,
        };
        let stale = report.source_fingerprint != script_fingerprint;
        let line = |location: &Option<ScriptLocation>| {
            location.as_ref().filter(|_| !stale).map(|loc| loc.line)
        };
        let tests = report.tests.iter().filter(|test| test.phase == phase);
        let mut failures: Vec<HookFailure> = tests
            .clone()
            .filter(|test| !test.passed)
            .map(|test| HookFailure {
                message: match &test.error {
                    Some(error) => format!("{}: {error}", test.name),
                    None => test.name.clone(),
                },
                line: line(&test.location),
            })
            .collect();
        let errors = || {
            report
                .hooks
                .iter()
                .filter(|hook| hook.phase == phase)
                .filter_map(|hook| hook.error.as_ref())
        };
        failures.extend(errors().map(|error| HookFailure {
            message: error.message.clone(),
            line: line(&error.location),
        }));
        Self {
            passed: tests.filter(|test| test.passed).count(),
            failures,
            aborted: errors().any(|error| error.kind == ScriptErrorKind::Aborted),
            stale,
        }
    }

    /// Short text next to the tabs, such as `1 failed`. `None` when the hook reported nothing.
    pub fn summary(&self) -> Option<String> {
        let text = if self.aborted {
            "Request stopped".to_owned()
        } else if !self.failures.is_empty() {
            format!("{} failed", self.failures.len())
        } else if self.passed > 0 {
            format!("{} passed", self.passed)
        } else {
            return None;
        };
        Some(if self.stale {
            format!("Last run: {}", text.to_lowercase())
        } else {
            text
        })
    }
}

/// Spawn the request worker thread and invoke `on_done` once the [`ScriptOutcome`] has
/// been sent over the channel.
///
/// Non-script requests run on a lightweight `"reqdeck-http"` thread with the default
/// OS stack size. Scripted requests delegate to the QuickJS worker (`"reqdeck-script"`,
/// 8 MiB stack) when the `scripting` feature is enabled.
pub fn spawn(
    mut prepared: PreparedRequest,
    cancel: Arc<AtomicBool>,
    on_done: impl FnOnce() + Send + 'static,
) -> Result<mpsc::Receiver<ScriptOutcome>> {
    let Some(plan) = prepared.script.take() else {
        let (sender, receiver) = mpsc::channel();
        std::thread::Builder::new()
            .name("reqdeck-http".into())
            .spawn(move || {
                let effective_method = prepared.request.method.clone();
                let effective_url = prepared.request.url.clone();
                let response = http::execute_prepared(
                    &prepared.request,
                    &prepared.prepared_body,
                    &prepared.workspace_root,
                    &prepared.file_path,
                    http::REQUEST_TIMEOUT,
                    &cancel,
                );
                let _ = sender.send(ScriptOutcome {
                    response,
                    report: None,
                    overlay: Vec::new(),
                    effective_method,
                    effective_url,
                    observed_secrets: prepared.secret_mask,
                });
                on_done();
            })
            .context("Could not start HTTP worker")?;
        return Ok(receiver);
    };

    #[cfg(feature = "scripting")]
    {
        api::spawn_scripted(prepared, plan, cancel, on_done)
    }

    #[cfg(not(feature = "scripting"))]
    {
        let _ = (plan, cancel, on_done);
        bail!("Scripting support is not enabled in this build")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_is_atomic_when_a_later_op_fails() {
        let mut vars = ScriptVars::default();
        for index in 0..MAX_SCRIPT_VARS_ENTRIES - 1 {
            vars.set(format!("v{index}"), "ok".into()).unwrap();
        }
        let before = vars.clone();
        let ops = [
            OverlayOp::Set {
                name: "fills_last_slot".into(),
                value: "yes".into(),
            },
            OverlayOp::Set {
                name: "overflows".into(),
                value: "no".into(),
            },
        ];

        assert!(vars.apply(&ops).is_err());
        assert_eq!(vars, before, "failed batch must not partially apply");
        assert!(!vars.as_values_ref().contains_key("fills_last_slot"));
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        fn op_strategy() -> impl Strategy<Value = OverlayOp> {
            prop_oneof![
                ("[a-zA-Z_][a-zA-Z0-9_]{0,8}", "[a-zA-Z0-9 _-]{0,32}")
                    .prop_map(|(name, value)| OverlayOp::Set { name, value }),
                // Include invalid names / NUL values to exercise atomic rollback.
                ("1bad", "val").prop_map(|(name, value)| OverlayOp::Set { name, value }),
                ("[a-zA-Z_]{1,4}", "a\0b").prop_map(|(name, value)| OverlayOp::Set { name, value }),
                "[a-zA-Z_][a-zA-Z0-9_]{0,8}".prop_map(|name| OverlayOp::Unset { name }),
            ]
        }

        proptest! {
            #[test]
            fn script_vars_apply_is_always_atomic_and_within_bounds(
                preseed in prop_oneof![Just(0usize), Just(MAX_SCRIPT_VARS_ENTRIES - 3)],
                batches in prop::collection::vec(prop::collection::vec(op_strategy(), 1..8), 1..6),
            ) {
                let mut vars = ScriptVars::default();
                for i in 0..preseed {
                    vars.set(format!("seed_{i}"), "v".into()).unwrap();
                }
                for batch in batches {
                    let before = vars.clone();
                    if vars.apply(&batch).is_err() {
                        prop_assert_eq!(&vars, &before);
                    }
                    prop_assert!(vars.len() <= MAX_SCRIPT_VARS_ENTRIES);
                    let actual_bytes: usize = vars.iter().map(|(k, v)| k.len() + v.len()).sum();
                    prop_assert_eq!(vars.total_bytes, actual_bytes);
                    prop_assert!(vars.total_bytes <= MAX_SCRIPT_VARS_BYTES);
                }
            }
        }
    }
}
