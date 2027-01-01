//! UI-agnostic, read-only request runner shared by headless callers (CLI) and GUI
//! batch classification.
//!
//! `Runner` never mutates workspace files or user state (`state.json`). It reads
//! `.http` files once per [`Runner::run`] invocation through [`crate::fs_safe`],
//! resolves all requested blocks before sending anything, runs them sequentially
//! in a single [`WorkspaceSession`], and returns secret-safe results with an
//! opaque [`env::SecretMask`] for output redaction.

use crate::{
    editor::SyntaxKind,
    env::{self, SecretMask},
    explorer::{self, FileTypeFilter},
    fs_safe,
    http::HttpResponse,
    parser,
    request::{SourceRequestContext, prepare_request_from_source},
    script::{self, HookReport, ScriptErrorKind},
    workspace::WorkspaceSession,
};
use anyhow::{Context as _, Result, bail};
use std::{
    collections::BTreeSet,
    fmt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

/// How often a running step checks the cancellation flag.
const CANCEL_POLL: Duration = Duration::from_millis(50);
/// How long a cancelled step waits for the worker to report before abandoning it.
const CANCEL_GRACE: Duration = Duration::from_millis(250);

/// Policy governing `<file>.http.js` sidecar script execution in [`Runner`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptPolicy {
    /// Load and run sidecars when present. Errors in builds without the `scripting` feature.
    Run,
    /// Do not load or execute sidecars; emit a warning when a sidecar is present.
    Skip,
    /// Fail pre-flight with [`SidecarRefusedError`] when a sidecar is present.
    Refuse,
}

/// Error returned when a `.http` file has a sidecar script and [`ScriptPolicy::Refuse`] is active.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidecarRefusedError {
    pub path: PathBuf,
}

impl fmt::Display for SidecarRefusedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Sidecar script '{}' cannot run because scripts are not allowed for this workspace",
            fs_safe::format_posix_path(&self.path)
        )
    }
}

impl std::error::Error for SidecarRefusedError {}

/// Identifies a request block within a `.http` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selector {
    /// Matches `# @name <id>` first, then an explicit `### <title>`. Errors if ambiguous.
    Name(String),
    /// 1-based block index within the `.http` file (`1..=blocks.len()`).
    Index(usize),
}

/// Normalized classification of a single executed request step.
///
/// Shared between [`Runner::run`] and the GUI's `Send All` batch runner so
/// stop-on-failure rules live in one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepStatus {
    /// HTTP response received (including 4xx/5xx) and all checks/hooks succeeded.
    Passed,
    /// HTTP response received, but one or more `test()` assertions failed.
    ChecksFailed,
    /// A script hook threw an error, timed out, hit limits, or failed overlay application.
    ScriptError,
    /// A pre-request hook called `req.abort(...)`.
    Aborted,
    /// HTTP transport/network failure (no response received).
    TransportError,
    /// Request parsing or variable/file preparation failed before sending.
    PrepareError,
    /// Execution was cancelled via the shared cancellation flag.
    Cancelled,
}

impl StepStatus {
    /// Returns `true` when sequential batch execution (`Runner::run` / GUI `Send All`)
    /// must stop after this step.
    pub fn should_stop_batch(self) -> bool {
        !matches!(self, Self::Passed)
    }
}

/// Classify the outcome of a single request execution.
///
/// Matches GUI `Send All` semantics:
/// - HTTP 4xx/5xx responses with no script/assertion failures are [`StepStatus::Passed`].
/// - Failed `test()` checks take precedence over post-send hook errors when a response exists.
/// - `req.abort()` takes precedence over generic hook/transport errors.
pub fn classify_outcome(
    response: &Result<HttpResponse>,
    report: Option<&HookReport>,
    cancelled: bool,
) -> StepStatus {
    let script_cancelled = report.is_some_and(|r| {
        r.hooks.iter().any(|h| {
            h.error
                .as_ref()
                .is_some_and(|e| e.kind == ScriptErrorKind::Cancelled)
        })
    });
    if script_cancelled || (cancelled && response.is_err()) {
        return StepStatus::Cancelled;
    }

    match response {
        Ok(_) => {
            if let Some(report) = report {
                if report.failed_test_count() > 0 {
                    return StepStatus::ChecksFailed;
                }
                if report.has_hook_error() {
                    return StepStatus::ScriptError;
                }
            }
            StepStatus::Passed
        }
        Err(_) => {
            if let Some(report) = report {
                if report.aborted.is_some() {
                    return StepStatus::Aborted;
                }
                if report.has_hook_error() {
                    return StepStatus::ScriptError;
                }
            }
            StepStatus::TransportError
        }
    }
}

/// Truncate `text` to at most `max_bytes` bytes on a UTF-8 character boundary.
/// Returns `(prefix, was_truncated)`.
pub fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> (&str, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let end = text.floor_char_boundary(max_bytes);
    (&text[..end], true)
}

/// Metadata for a single request block returned by [`Runner::list_requests`].
///
/// Always stores the raw, unresolved URL from the `.http` source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedRequest {
    pub file: PathBuf,
    /// 1-based block index within `file`.
    pub index: usize,
    pub name: String,
    pub request_id: Option<String>,
    pub method: Option<String>,
    pub url: Option<String>,
    pub has_sidecar: bool,
    pub parse_error: Option<String>,
}

/// Result of [`Runner::list_requests`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub requests: Vec<ListedRequest>,
    pub skipped_files: usize,
}

/// Result of executing a single request step in [`Runner::run`].
pub struct StepResult {
    pub file: PathBuf,
    /// 1-based block index within `file`.
    pub index: usize,
    pub name: String,
    pub request_id: Option<String>,
    pub method: Option<String>,
    pub effective_url: Option<String>,
    pub status: StepStatus,
    pub response: Option<HttpResponse>,
    pub report: Option<HookReport>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
    pub cached_as: Option<String>,
    secret_mask: SecretMask,
}

impl StepResult {
    /// Mask all secret values known to the runner (env, session overlay, accessed `$env.*`,
    /// and secrets written by scripts, from any step of the run) inside `text`.
    pub fn mask(&self, text: &str) -> String {
        self.secret_mask.mask(text)
    }

    /// Borrow the opaque [`SecretMask`] collected for this step.
    pub fn secret_mask(&self) -> &SecretMask {
        &self.secret_mask
    }
}

impl fmt::Debug for StepResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StepResult")
            .field("file", &self.file)
            .field("index", &self.index)
            .field("name", &self.name)
            .field("request_id", &self.request_id)
            .field("method", &self.method)
            .field(
                "effective_url",
                &self.effective_url.as_deref().map(|u| self.mask(u)),
            )
            .field("status", &self.status)
            .field("has_response", &self.response.is_some())
            .field("report", &self.report)
            .field("warnings", &self.warnings)
            .field("error", &self.error.as_deref().map(|e| self.mask(e)))
            .field("cached_as", &self.cached_as)
            .field("secret_mask", &self.secret_mask)
            .finish()
    }
}

/// Position of a finished step within a [`Runner::run`] call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepProgress {
    /// 1-based position in run order.
    pub position: usize,
    pub total: usize,
}

/// Complete result of [`Runner::run`].
#[derive(Debug)]
pub struct RunResult {
    pub file: PathBuf,
    pub environment: Option<PathBuf>,
    pub planned_steps: usize,
    pub stopped_early: bool,
    pub warnings: Vec<String>,
    pub steps: Vec<StepResult>,
}

impl RunResult {
    /// Returns `true` when every planned step executed and passed.
    pub fn all_passed(&self) -> bool {
        !self.stopped_early
            && self.steps.len() == self.planned_steps
            && self.steps.iter().all(|s| s.status == StepStatus::Passed)
    }
}

/// Headless, read-only request runner over a ReqDeck workspace.
pub struct Runner {
    root: PathBuf,
    session: WorkspaceSession,
    scripts: ScriptPolicy,
    /// Every secret seen so far. Kept across steps because a value can travel to a later
    /// step under another name, such as `vars.set("x", vars.env("DEPLOY"))`.
    known_secrets: SecretMask,
}

impl Runner {
    /// Open a workspace root after validating it is safe and outside `.git`/`.reqdeck`.
    pub fn open(root: &Path, scripts: ScriptPolicy) -> Result<Self> {
        let canonical = fs_safe::canonical_safe_root(root)?;
        std::fs::read_dir(&canonical).context("Could not read the workspace folder")?;
        Ok(Self {
            root: canonical,
            session: WorkspaceSession::default(),
            scripts,
            known_secrets: SecretMask::default(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn scripts(&self) -> ScriptPolicy {
        self.scripts
    }

    pub fn selected_environment(&self) -> Option<&Path> {
        self.session.selected_environment()
    }

    pub fn environment_label(&self) -> String {
        self.session.environment_label()
    }

    pub fn session(&self) -> &WorkspaceSession {
        &self.session
    }

    /// Discover all valid `env/*.env` files inside the workspace.
    pub fn environments(&self) -> Result<Vec<PathBuf>> {
        env::discover(&self.root)
    }

    /// Resolve a user-supplied environment name (`dev` or `env/dev.env`) strictly against
    /// [`Self::environments`].
    pub fn resolve_environment(&self, name: &str) -> Result<PathBuf> {
        let trimmed = name.trim();
        let discovered = self.environments()?;
        if trimmed.is_empty()
            || trimmed.contains('\0')
            || trimmed.contains("..")
            || trimmed.starts_with('/')
            || trimmed.starts_with('\\')
        {
            bail!("{}", invalid_env_message(trimmed, &discovered));
        }
        let normalized_posix = trimmed.replace('\\', "/");
        if let Some(found) = discovered
            .iter()
            .find(|path| fs_safe::format_posix_path(path) == normalized_posix)
        {
            return Ok(found.clone());
        }
        let mut stem_matches = discovered
            .iter()
            .filter(|path| env::env_label(path) == trimmed);
        if let Some(first) = stem_matches.next() {
            if let Some(second) = stem_matches.next() {
                let mut all = vec![first, second];
                all.extend(stem_matches);
                let choices: Vec<String> = all
                    .into_iter()
                    .map(|p| fs_safe::format_posix_path(p))
                    .collect();
                bail!(
                    "Environment '{trimmed}' is ambiguous; specify one of: {}",
                    choices.join(", ")
                );
            }
            return Ok(first.clone());
        }
        bail!("{}", invalid_env_message(trimmed, &discovered));
    }

    /// Select an environment (`dev`, `env/dev.env`, or `None` for no environment).
    /// Switching environments clears cached `# @name` responses and script variables.
    pub fn set_environment(&mut self, name: Option<&str>) -> Result<()> {
        let next = match name {
            Some(raw) => Some(self.resolve_environment(raw)?),
            None => None,
        };
        self.session.set_environment(next);
        Ok(())
    }

    /// List requests across the whole workspace (`file = None`) or a single `.http` file.
    pub fn list_requests(&self, file: Option<&Path>) -> Result<Listing> {
        if let Some(file) = file {
            let normalized = fs_safe::normalize_workspace_relative(file)?;
            if SyntaxKind::for_path(&normalized) != SyntaxKind::Http {
                bail!(
                    "'{}' is not a .http file",
                    fs_safe::format_posix_path(&normalized)
                );
            }
            let display = fs_safe::format_posix_path(&normalized);
            let source = fs_safe::read_workspace_utf8_bounded(
                &self.root,
                &normalized,
                fs_safe::MAX_TEXT_FILE_BYTES,
                &display,
                "8 MiB editable text file limit",
            )?;
            let has_sidecar = script::discover::has_sidecar(&self.root, &normalized);
            return Ok(Listing {
                requests: extract_listed_requests(&normalized, &source, has_sidecar),
                skipped_files: 0,
            });
        }

        let tree = explorer::scan(&self.root)?;
        let http_tree = explorer::filter_tree_by_type(&tree, FileTypeFilter::Http);
        let http_files = explorer::file_paths(&http_tree);
        let mut listing = Listing::default();

        for path in http_files {
            let display = fs_safe::format_posix_path(&path);
            let Ok(source) = fs_safe::read_workspace_utf8_bounded(
                &self.root,
                &path,
                fs_safe::MAX_TEXT_FILE_BYTES,
                &display,
                "8 MiB editable text file limit",
            ) else {
                listing.skipped_files += 1;
                continue;
            };
            let has_sidecar = script::discover::has_sidecar(&self.root, &path);
            listing
                .requests
                .extend(extract_listed_requests(&path, &source, has_sidecar));
        }

        Ok(listing)
    }

    /// Run selected requests from `file` sequentially in this runner's session.
    ///
    /// - Empty `selectors` runs every request in the file in order.
    /// - All selectors and sidecar policies are validated before sending the first request.
    /// - Calls `on_step` after each finished step, before the next one is sent.
    /// - Stops on transport, prepare, script, check, abort, or cancellation failures;
    ///   continues on HTTP 4xx/5xx responses with no script/check failures.
    pub fn run(
        &mut self,
        file: &Path,
        selectors: &[Selector],
        cancel: &Arc<AtomicBool>,
        mut on_step: impl FnMut(&StepResult, StepProgress),
    ) -> Result<RunResult> {
        let normalized = fs_safe::normalize_workspace_relative(file)?;
        if SyntaxKind::for_path(&normalized) != SyntaxKind::Http {
            bail!(
                "Requests can only be sent from .http files ('{}')",
                fs_safe::format_posix_path(&normalized)
            );
        }
        let display = fs_safe::format_posix_path(&normalized);
        // Read once per run so block indexes cannot shift mid-run.
        let source = fs_safe::read_workspace_utf8_bounded(
            &self.root,
            &normalized,
            fs_safe::MAX_TEXT_FILE_BYTES,
            &display,
            "8 MiB editable text file limit",
        )?;

        let blocks = parser::parse(&source);
        let plan_indices = resolve_selectors(&display, &source, &blocks, selectors)?;

        let mut run_warnings = Vec::new();
        let load_scripts = self.evaluate_sidecar_policy(&normalized, &mut run_warnings)?;

        let planned_steps = plan_indices.len();
        let mut steps = Vec::with_capacity(planned_steps);
        let mut stopped_early = false;

        for (step_pos, block_index) in plan_indices.into_iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                let block = &blocks[block_index];
                let (method, url) = block.method_and_url();
                let step = StepResult {
                    file: normalized.clone(),
                    index: block_index + 1,
                    name: block.name.clone(),
                    request_id: block.request_id.clone(),
                    method: method.map(str::to_owned),
                    effective_url: url.map(str::to_owned),
                    status: StepStatus::Cancelled,
                    response: None,
                    report: None,
                    warnings: Vec::new(),
                    error: Some("Request cancelled".into()),
                    cached_as: None,
                    secret_mask: self.fallback_secret_mask(&source),
                };
                on_step(
                    &step,
                    StepProgress {
                        position: step_pos + 1,
                        total: planned_steps,
                    },
                );
                steps.push(step);
                stopped_early = step_pos + 1 < planned_steps;
                break;
            }

            let mut step = self.run_block(
                &normalized,
                &source,
                &blocks[block_index],
                block_index,
                load_scripts,
                cancel,
            );
            self.known_secrets.merge(&step.secret_mask);
            step.secret_mask = self.known_secrets.clone();
            let should_stop = step.status.should_stop_batch();
            on_step(
                &step,
                StepProgress {
                    position: step_pos + 1,
                    total: planned_steps,
                },
            );
            steps.push(step);
            if should_stop {
                stopped_early = step_pos + 1 < planned_steps;
                break;
            }
        }

        // A later step may have revealed that a value shown by an earlier one is secret.
        for step in &mut steps {
            step.secret_mask.merge(&self.known_secrets);
        }

        Ok(RunResult {
            file: normalized,
            environment: self.session.selected_environment().map(Path::to_path_buf),
            planned_steps,
            stopped_early,
            warnings: run_warnings,
            steps,
        })
    }

    fn evaluate_sidecar_policy(
        &self,
        http_path: &Path,
        run_warnings: &mut Vec<String>,
    ) -> Result<bool> {
        let sidecar_path = script::discover::sidecar_path(http_path);
        let sidecar_posix = fs_safe::format_posix_path(&sidecar_path);
        let exists = script::discover::sidecar_exists(&self.root, http_path)?;
        if !exists {
            return Ok(false);
        }
        match self.scripts {
            ScriptPolicy::Run => {
                if !cfg!(feature = "scripting") {
                    bail!(
                        "Sidecar script '{sidecar_posix}' cannot run because scripting support is not enabled in this build"
                    );
                }
                Ok(true)
            }
            ScriptPolicy::Skip => {
                run_warnings.push(format!("Skipped sidecar script '{sidecar_posix}'"));
                Ok(false)
            }
            ScriptPolicy::Refuse => Err(anyhow::Error::new(SidecarRefusedError {
                path: sidecar_path,
            })),
        }
    }

    fn run_block(
        &mut self,
        file_path: &Path,
        source: &str,
        block: &parser::RequestBlock,
        block_index: usize,
        load_scripts: bool,
        cancel: &Arc<AtomicBool>,
    ) -> StepResult {
        let fallback_method = block.method_and_url().0.map(str::to_owned);
        let fallback_url = block.method_and_url().1.map(str::to_owned);

        let mut prepared = match prepare_request_from_source(
            SourceRequestContext {
                root: &self.root,
                selected_environment: self.session.selected_environment(),
                file_path,
                source,
                cached_responses: self.session.cached_responses(),
                script_vars: self.session.script_vars(),
                load_scripts,
            },
            |_src, blocks| {
                blocks
                    .get(block_index)
                    .with_context(|| format!("Request #{} does not exist", block_index + 1))
            },
        ) {
            Ok(prepared) => prepared,
            Err(error) => {
                return StepResult {
                    file: file_path.to_path_buf(),
                    index: block_index + 1,
                    name: block.name.clone(),
                    request_id: block.request_id.clone(),
                    method: fallback_method,
                    effective_url: fallback_url,
                    status: StepStatus::PrepareError,
                    response: None,
                    report: None,
                    warnings: Vec::new(),
                    error: Some(format!("{error:#}")),
                    cached_as: None,
                    secret_mask: self.fallback_secret_mask(source),
                };
            }
        };

        // Scripts mask their logs while running, so they need earlier steps' secrets too.
        prepared.secret_mask.merge(&self.known_secrets);
        let request_name = prepared.name.clone();
        let request_id = prepared.request_id.clone();
        let initial_method = prepared.request.method.clone();
        let initial_url = prepared.request.url.clone();
        let initial_mask = prepared.secret_mask.clone();

        let receiver = match script::spawn(prepared, Arc::clone(cancel), || {}) {
            Ok(receiver) => receiver,
            Err(error) => {
                return StepResult {
                    file: file_path.to_path_buf(),
                    index: block_index + 1,
                    name: request_name,
                    request_id,
                    method: Some(initial_method),
                    effective_url: Some(initial_url),
                    status: StepStatus::PrepareError,
                    response: None,
                    report: None,
                    warnings: Vec::new(),
                    error: Some(format!("{error:#}")),
                    cached_as: None,
                    secret_mask: initial_mask,
                };
            }
        };

        let outcome = match wait_for_outcome(&receiver, cancel) {
            Ok(outcome) => outcome,
            Err(message) => script::ScriptOutcome {
                response: Err(anyhow::anyhow!(message)),
                report: None,
                overlay: Vec::new(),
                effective_method: initial_method.clone(),
                effective_url: initial_url.clone(),
                observed_secrets: initial_mask.clone(),
            },
        };

        let mut secret_mask = initial_mask;
        secret_mask.merge(&outcome.observed_secrets);

        let mut warnings = Vec::new();
        let mut overlay_error: Option<String> = None;
        if !outcome.overlay.is_empty()
            && let Err(err) = self.session.apply_script_overlay(&outcome.overlay)
        {
            overlay_error = Some(format!("Could not apply script variables: {err:#}"));
        }

        // Also include any secret-named session variables now active in the overlay.
        let session_secret_values: Vec<String> = self
            .session
            .script_vars()
            .iter()
            .filter(|(k, _)| env::is_secret_name(k))
            .map(|(_, v)| v.to_owned())
            .collect();
        secret_mask.merge(&SecretMask::from_values(session_secret_values));

        let mut cached_as = None;
        if let Ok(response) = &outcome.response
            && let Some(id) = request_id.as_ref()
        {
            self.session
                .record_named_response(file_path.to_path_buf(), id.clone(), response);
            cached_as = Some(id.clone());
        }

        let cancelled = cancel.load(Ordering::Relaxed);
        let mut status = classify_outcome(&outcome.response, outcome.report.as_ref(), cancelled);
        if overlay_error.is_some() && status == StepStatus::Passed {
            status = StepStatus::ScriptError;
        }

        if let Some(report) = &outcome.report {
            warnings.extend(report.warnings.iter().cloned());
        }

        let effective_method = if outcome.effective_method.is_empty() {
            initial_method
        } else {
            outcome.effective_method
        };
        let effective_url = if outcome.effective_url.is_empty() {
            initial_url
        } else {
            outcome.effective_url
        };

        let (response, error) = match outcome.response {
            Ok(resp) => {
                let err = overlay_error.or_else(|| {
                    outcome
                        .report
                        .as_ref()
                        .and_then(|r| first_step_failure_message(r, status))
                });
                (Some(resp), err)
            }
            Err(err) => {
                let primary = format!("{err:#}");
                let combined = match overlay_error {
                    Some(ov) => format!("{primary}; {ov}"),
                    None => primary,
                };
                (None, Some(combined))
            }
        };

        StepResult {
            file: file_path.to_path_buf(),
            index: block_index + 1,
            name: request_name,
            request_id,
            method: Some(effective_method),
            effective_url: Some(effective_url),
            status,
            response,
            report: outcome.report,
            warnings,
            error,
            cached_as,
            secret_mask,
        }
    }

    fn fallback_secret_mask(&self, source: &str) -> SecretMask {
        let accessed = BTreeSet::new();
        if let Ok(vars) = env::Variables::load_with_overlay_lossy(
            &self.root,
            self.session.selected_environment(),
            source,
            self.session.script_vars().as_values_ref(),
        ) {
            return SecretMask::from_values(
                vars.secret_mask_values(&accessed, self.session.script_vars().as_values_ref()),
            );
        }
        SecretMask::from_values(
            self.session
                .script_vars()
                .iter()
                .filter(|(k, _)| env::is_secret_name(k))
                .map(|(_, v)| v.to_owned()),
        )
    }
}

/// Wait for a step's outcome, giving up shortly after `cancel` is set: the worker cannot notice
/// cancellation while it is connecting or waiting for response headers.
fn wait_for_outcome(
    receiver: &mpsc::Receiver<script::ScriptOutcome>,
    cancel: &AtomicBool,
) -> std::result::Result<script::ScriptOutcome, &'static str> {
    loop {
        let cancelled = cancel.load(Ordering::Relaxed);
        let wait = if cancelled { CANCEL_GRACE } else { CANCEL_POLL };
        match receiver.recv_timeout(wait) {
            Ok(outcome) => return Ok(outcome),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if cancelled {
                    return Err("Request cancelled");
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("HTTP worker stopped unexpectedly");
            }
        }
    }
}

fn first_step_failure_message(report: &HookReport, status: StepStatus) -> Option<String> {
    match status {
        StepStatus::ChecksFailed => {
            let failed = report.failed_test_count();
            let noun = if failed == 1 { "check" } else { "checks" };
            Some(format!("{failed} {noun} failed"))
        }
        StepStatus::ScriptError => report
            .hooks
            .iter()
            .find_map(|h| h.error.as_ref().map(ToString::to_string)),
        StepStatus::Aborted => report.aborted.clone(),
        _ => None,
    }
}

fn extract_listed_requests(file: &Path, source: &str, has_sidecar: bool) -> Vec<ListedRequest> {
    let doc = parser::parse_document(crate::strip_utf8_bom(source));
    doc.blocks
        .into_iter()
        .enumerate()
        .map(|(idx, block)| {
            let (method, url, parse_error) = match block.request {
                Ok(req) => (Some(req.method), Some(req.url), None),
                Err(err) => (None, None, Some(err)),
            };
            ListedRequest {
                file: file.to_path_buf(),
                index: idx + 1,
                name: block.name,
                request_id: block.request_id,
                method,
                url,
                has_sidecar,
                parse_error,
            }
        })
        .collect()
}

fn resolve_selectors(
    file_display: &str,
    source: &str,
    blocks: &[parser::RequestBlock],
    selectors: &[Selector],
) -> Result<Vec<usize>> {
    if blocks.is_empty() {
        bail!("No requests found in '{file_display}'");
    }
    if selectors.is_empty() {
        return Ok((0..blocks.len()).collect());
    }

    let mut resolved = Vec::with_capacity(selectors.len());
    for selector in selectors {
        let index = match selector {
            Selector::Index(one_based) => {
                if *one_based == 0 || *one_based > blocks.len() {
                    bail!(
                        "Request index {one_based} is out of range for '{file_display}' (valid range: 1..={})",
                        blocks.len()
                    );
                }
                one_based - 1
            }
            Selector::Name(query) => resolve_name_selector(file_display, source, blocks, query)?,
        };
        resolved.push(index);
    }
    Ok(resolved)
}

fn resolve_name_selector(
    file_display: &str,
    source: &str,
    blocks: &[parser::RequestBlock],
    query: &str,
) -> Result<usize> {
    let needle = query.trim();
    if needle.is_empty() {
        bail!(
            "Request name cannot be empty in '{file_display}'. {}",
            valid_request_names_hint(source, blocks)
        );
    }

    // 1. Match `# @name` first.
    let by_id: Vec<usize> = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b.request_id.as_deref() == Some(needle))
        .map(|(i, _)| i)
        .collect();
    if by_id.len() == 1 {
        return Ok(by_id[0]);
    }
    if by_id.len() > 1 {
        bail!(
            "Request name '{needle}' matches multiple '# @name' blocks in '{file_display}':\n{}",
            format_ambiguous_matches(blocks, &by_id)
        );
    }

    // 2. Fall back to explicit `###` title (ignoring synthetic "Unnamed request").
    let by_title: Vec<usize> = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| parser::explicit_block_title(source, b) == Some(needle))
        .map(|(i, _)| i)
        .collect();
    if by_title.len() == 1 {
        return Ok(by_title[0]);
    }
    if by_title.len() > 1 {
        bail!(
            "Request name '{needle}' matches multiple '###' titles in '{file_display}':\n{}",
            format_ambiguous_matches(blocks, &by_title)
        );
    }

    bail!(
        "Request '{needle}' was not found in '{file_display}'. {}",
        valid_request_names_hint(source, blocks)
    );
}

fn format_ambiguous_matches(blocks: &[parser::RequestBlock], indices: &[usize]) -> String {
    indices
        .iter()
        .map(|&idx| {
            let block = &blocks[idx];
            let id_suffix = block
                .request_id
                .as_deref()
                .map(|id| format!(" (@{id})"))
                .unwrap_or_default();
            let req_suffix = match block.method_and_url() {
                (Some(m), Some(u)) => format!(" [{m} {u}]"),
                _ => String::new(),
            };
            format!("  - #{}: {}{id_suffix}{req_suffix}", idx + 1, block.name)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn valid_request_names_hint(source: &str, blocks: &[parser::RequestBlock]) -> String {
    let mut labels = Vec::new();
    for (idx, block) in blocks.iter().enumerate() {
        let explicit_title = parser::explicit_block_title(source, block);
        match (block.request_id.as_deref(), explicit_title) {
            (Some(id), Some(title)) if id != title => labels.push(format!("{id} ({title})")),
            (Some(id), _) => labels.push(id.to_owned()),
            (None, Some(title)) => labels.push(title.to_owned()),
            (None, None) => labels.push(format!("#{}", idx + 1)),
        }
    }
    format!("Available requests: {}", labels.join(", "))
}

fn invalid_env_message(name: &str, discovered: &[PathBuf]) -> String {
    if discovered.is_empty() {
        format!("Environment '{name}' was not found (no env/*.env files exist in this workspace)")
    } else {
        let available: Vec<String> = discovered.iter().map(|p| env::env_label(p)).collect();
        format!(
            "Environment '{name}' was not found. Available environments: {}",
            available.join(", ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestServer;
    use std::fs;

    fn no_cancel() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(false))
    }

    #[test]
    fn cancelling_stops_waiting_for_a_server_that_never_replies() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("slow.http"),
            format!("GET http://{addr}/a\n\n### B\nGET http://{addr}/b\n"),
        )
        .unwrap();

        let cancel = no_cancel();
        let canceller = std::thread::spawn({
            let cancel = Arc::clone(&cancel);
            move || {
                // Keep the connection open, without a reply, until the test ends.
                let connection = listener.accept().unwrap();
                cancel.store(true, Ordering::Relaxed);
                connection
            }
        });
        let started = std::time::Instant::now();
        let result = Runner::open(dir.path(), ScriptPolicy::Refuse)
            .unwrap()
            .run(Path::new("slow.http"), &[], &cancel, |_, _| {})
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(result.steps.len(), 1);
        assert_eq!(result.steps[0].status, StepStatus::Cancelled);
        drop(canceller.join().unwrap());
    }

    #[test]
    fn chains_named_responses_and_normalizes_curdir_file_paths() {
        let login_server =
            TestServer::start(200, "application/json", r#"{"token":"jwt-secret-99"}"#).unwrap();
        let me_server = TestServer::start(200, "application/json", r#"{"user":"ada"}"#).unwrap();

        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("auth")).unwrap();
        fs::write(
            dir.path().join("auth/flow.http"),
            format!(
                concat!(
                    "### Login\n",
                    "# @name login\n",
                    "POST {}/login\n",
                    "Content-Type: application/json\n\n",
                    "{{\"u\":\"demo\"}}\n\n",
                    "### Current user\n",
                    "# @name me\n",
                    "GET {}/me\n",
                    "Authorization: Bearer {{{{login.response.body.$.token}}}}\n",
                ),
                login_server.url, me_server.url
            ),
        )
        .unwrap();

        let before_bytes = fs::read(dir.path().join("auth/flow.http")).unwrap();
        let mut runner = Runner::open(dir.path(), ScriptPolicy::Run).unwrap();
        let mut seen = Vec::new();
        let mut positions = Vec::new();
        let result = runner
            .run(
                Path::new("./auth/./flow.http"),
                &[],
                &no_cancel(),
                |step, progress| {
                    assert_eq!(progress.total, 2);
                    positions.push(progress.position);
                    seen.push((step.index, step.status))
                },
            )
            .unwrap();
        assert_eq!(positions, [1, 2]);

        assert!(result.all_passed());
        assert_eq!(result.file, PathBuf::from("auth").join("flow.http"));
        assert_eq!(seen, vec![(1, StepStatus::Passed), (2, StepStatus::Passed)]);
        assert_eq!(result.steps[0].cached_as.as_deref(), Some("login"));
        assert_eq!(
            me_server.received().header("authorization"),
            Some("Bearer jwt-secret-99")
        );
        // Workspace files are byte-identical after a run.
        assert_eq!(
            fs::read(dir.path().join("auth/flow.http")).unwrap(),
            before_bytes
        );
    }

    #[test]
    fn repeated_selectors_run_in_order_and_bad_selector_sends_nothing() {
        let first_server =
            TestServer::start(200, "application/json", r#"{"token":"tok-1"}"#).unwrap();
        let second_server = TestServer::start(200, "text/plain", "ok").unwrap();

        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("flow.http"),
            format!(
                concat!(
                    "### Unused\n",
                    "GET http://127.0.0.1:1/never\n\n",
                    "### Login\n",
                    "# @name login\n",
                    "POST {}/login\n\n",
                    "### Profile\n",
                    "GET {}/profile\n",
                    "X-Token: {{{{login.response.body.token}}}}\n",
                ),
                first_server.url, second_server.url
            ),
        )
        .unwrap();

        let mut runner = Runner::open(dir.path(), ScriptPolicy::Run).unwrap();

        // One bad selector in the list must fail pre-flight without sending anything.
        let err = runner
            .run(
                Path::new("flow.http"),
                &[
                    Selector::Name("login".into()),
                    Selector::Name("nope".into()),
                ],
                &no_cancel(),
                |_, _| panic!("on_step must not be called when selector resolution fails"),
            )
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("nope"), "{msg}");
        assert!(msg.contains("login"), "should list valid names: {msg}");
        assert!(msg.contains("Profile"), "should list valid titles: {msg}");

        // Valid multi-selector run shares session and skips block #1 ("Unused").
        let result = runner
            .run(
                Path::new("flow.http"),
                &[
                    Selector::Name("login".into()),
                    Selector::Name("Profile".into()),
                ],
                &no_cancel(),
                |_, _| {},
            )
            .unwrap();
        assert!(result.all_passed());
        assert_eq!(result.steps.len(), 2);
        assert_eq!(result.steps[0].index, 2);
        assert_eq!(result.steps[1].index, 3);
        assert_eq!(second_server.received().header("x-token"), Some("tok-1"));
    }

    #[test]
    fn http_500_continues_while_transport_and_prepare_errors_stop() {
        let s500 = TestServer::start(500, "text/plain", "boom").unwrap();
        let s200 = TestServer::start(200, "text/plain", "still-ran").unwrap();

        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_addr = closed.local_addr().unwrap();
        drop(closed);

        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("batch.http"),
            format!(
                concat!(
                    "### Failing status\n",
                    "GET {}/500\n\n",
                    "### After 500\n",
                    "GET {}/200\n\n",
                    "### Refused\n",
                    "GET http://{}/down\n\n",
                    "### Never reached\n",
                    "GET http://127.0.0.1:1/never\n",
                ),
                s500.url, s200.url, closed_addr
            ),
        )
        .unwrap();

        let mut runner = Runner::open(dir.path(), ScriptPolicy::Run).unwrap();
        let result = runner
            .run(Path::new("batch.http"), &[], &no_cancel(), |_, _| {})
            .unwrap();

        assert!(!result.all_passed());
        assert!(result.stopped_early);
        assert_eq!(result.planned_steps, 4);
        assert_eq!(result.steps.len(), 3);
        assert_eq!(result.steps[0].status, StepStatus::Passed);
        assert_eq!(result.steps[0].response.as_ref().unwrap().status, 500);
        assert_eq!(result.steps[1].status, StepStatus::Passed);
        assert_eq!(result.steps[1].response.as_ref().unwrap().status, 200);
        assert_eq!(result.steps[2].status, StepStatus::TransportError);

        // Malformed block produces PrepareError and stops before later blocks.
        fs::write(
            dir.path().join("malformed.http"),
            "### Broken\nGET\n\n### Later\nGET http://127.0.0.1:1/never\n",
        )
        .unwrap();
        let malformed = runner
            .run(Path::new("malformed.http"), &[], &no_cancel(), |_, _| {})
            .unwrap();
        assert!(malformed.stopped_early);
        assert_eq!(malformed.steps.len(), 1);
        assert_eq!(malformed.steps[0].status, StepStatus::PrepareError);
    }

    #[test]
    fn selector_precedence_ambiguity_and_bounds() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("sel.http"),
            concat!(
                "### dup\n",
                "GET http://example.test/1\n\n",
                "### dup\n",
                "GET http://example.test/2\n\n",
                "### Shadowed title\n",
                "GET http://example.test/3\n\n",
                "### Different title\n",
                "# @name Shadowed title\n", // invalid @name, ignored
                "GET http://example.test/4\n\n",
                "### Alpha\n",
                "GET http://example.test/5\n\n",
                "### Beta\n",
                "# @name Alpha\n",
                "GET http://example.test/6\n",
            ),
        )
        .unwrap();

        let source = fs::read_to_string(dir.path().join("sel.http")).unwrap();
        let blocks = parser::parse(&source);

        // `# @name Alpha` wins over `### Alpha`.
        let chosen = resolve_selectors(
            "sel.http",
            &source,
            &blocks,
            &[Selector::Name("Alpha".into())],
        )
        .unwrap();
        assert_eq!(chosen, vec![5]);

        // Ambiguous title lists every match.
        let ambig = resolve_selectors(
            "sel.http",
            &source,
            &blocks,
            &[Selector::Name("dup".into())],
        )
        .unwrap_err();
        let msg = format!("{ambig:#}");
        assert!(msg.contains("#1: dup"), "{msg}");
        assert!(msg.contains("#2: dup"), "{msg}");

        // Out-of-range and 0 index rejected.
        assert!(resolve_selectors("sel.http", &source, &blocks, &[Selector::Index(0)]).is_err());
        assert!(resolve_selectors("sel.http", &source, &blocks, &[Selector::Index(99)]).is_err());

        // Synthetic "Unnamed request" is not matched by name.
        let unnamed = "GET http://example.test/only\n";
        let unnamed_blocks = parser::parse(unnamed);
        assert!(
            resolve_selectors(
                "u.http",
                unnamed,
                &unnamed_blocks,
                &[Selector::Name(parser::UNNAMED_REQUEST.into())]
            )
            .is_err()
        );
    }

    #[test]
    fn environment_switching_clears_session_and_rejects_unknown_or_traversing_names() {
        let s1 = TestServer::start(200, "application/json", r#"{"v":"from-dev"}"#).unwrap();

        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(
            dir.path().join("env/dev.env"),
            format!("base={}\napi_secret=dev-secret-value\n", s1.url),
        )
        .unwrap();
        fs::write(dir.path().join("env/prod.env"), "base=http://127.0.0.1:1\n").unwrap();
        fs::write(
            dir.path().join("api.http"),
            concat!(
                "### First\n",
                "# @name first\n",
                "GET {{base}}/one?k={{api_secret}}\n\n",
                "### Second\n",
                "GET {{base}}/two\n",
                "X-Prev: {{first.response.body.v}}\n",
            ),
        )
        .unwrap();

        let mut runner = Runner::open(dir.path(), ScriptPolicy::Run).unwrap();
        assert_eq!(
            runner.environments().unwrap(),
            vec![PathBuf::from("env/dev.env"), PathBuf::from("env/prod.env")]
        );

        // Unknown / traversing environment names are rejected and list available envs.
        for bad in ["staging", "../outside.env", "/etc/passwd", ""] {
            let err = format!("{:#}", runner.set_environment(Some(bad)).unwrap_err());
            assert!(err.contains("dev"), "bad={bad}: {err}");
            assert!(err.contains("prod"), "bad={bad}: {err}");
        }

        // Accepts both stem (`dev`) and relative path (`env/dev.env`).
        runner.set_environment(Some("dev")).unwrap();
        let res = runner
            .run(
                Path::new("api.http"),
                &[Selector::Name("first".into())],
                &no_cancel(),
                |_, _| {},
            )
            .unwrap();
        assert!(res.all_passed());
        assert!(
            runner
                .session()
                .cached_responses()
                .contains(Path::new("api.http"), "first")
        );

        // Unscripted run still carries secret mask and Debug never exposes raw secret.
        let step = &res.steps[0];
        assert!(
            !step
                .mask(step.effective_url.as_deref().unwrap())
                .contains("dev-secret-value")
        );
        let debug = format!("{step:?}");
        assert!(!debug.contains("dev-secret-value"), "{debug}");

        // Setting the same environment via `env/dev.env` keeps session intact.
        runner.set_environment(Some("env/dev.env")).unwrap();
        assert!(
            runner
                .session()
                .cached_responses()
                .contains(Path::new("api.http"), "first")
        );

        // Switching to `prod` clears cached responses.
        runner.set_environment(Some("prod")).unwrap();
        assert!(runner.session().cached_responses().is_empty());
    }

    #[test]
    fn list_requests_handles_workspace_and_single_file_and_detects_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("api")).unwrap();
        fs::write(
            dir.path().join("api/users.http"),
            "### Get\n# @name get_user\nGET {{base}}/users\n\n### Broken\nGET\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("api/users.http.js"),
            "beforeEach(() => {});\n",
        )
        .unwrap();
        fs::write(dir.path().join("bad.http"), [0xff, 0xfe]).unwrap();

        let runner = Runner::open(dir.path(), ScriptPolicy::Refuse).unwrap();
        let all = runner.list_requests(None).unwrap();
        assert_eq!(all.skipped_files, 1);
        assert_eq!(all.requests.len(), 2);
        assert_eq!(all.requests[0].index, 1);
        assert_eq!(all.requests[0].request_id.as_deref(), Some("get_user"));
        assert_eq!(all.requests[0].url.as_deref(), Some("{{base}}/users"));
        assert!(all.requests[0].has_sidecar);
        assert!(all.requests[1].parse_error.is_some());

        let single = runner
            .list_requests(Some(Path::new("./api/users.http")))
            .unwrap();
        assert_eq!(single.requests, all.requests);
        assert!(runner.list_requests(Some(Path::new("notes.txt"))).is_err());
    }

    #[test]
    fn script_policies_refuse_and_skip_and_no_scripting_behavior() {
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("a.http"),
            format!("### Ping\nGET {}/ping\n", server.url),
        )
        .unwrap();
        fs::write(
            dir.path().join("a.http.js"),
            "beforeEach((req) => { req.setHeader('X-Script', 'ran'); });\n",
        )
        .unwrap();

        // Refuse rejects pre-flight with typed SidecarRefusedError without sending.
        let mut refuse_runner = Runner::open(dir.path(), ScriptPolicy::Refuse).unwrap();
        let err = refuse_runner
            .run(Path::new("a.http"), &[], &no_cancel(), |_, _| {})
            .unwrap_err();
        let refused = err
            .downcast_ref::<SidecarRefusedError>()
            .expect("expected SidecarRefusedError");
        assert_eq!(refused.path, PathBuf::from("a.http.js"));

        // Skip runs the HTTP request without the script and emits a warning.
        let mut skip_runner = Runner::open(dir.path(), ScriptPolicy::Skip).unwrap();
        let skipped = skip_runner
            .run(Path::new("a.http"), &[], &no_cancel(), |_, _| {})
            .unwrap();
        assert!(skipped.all_passed());
        assert!(
            skipped
                .warnings
                .iter()
                .any(|w| w.contains("Skipped sidecar script") && w.contains("a.http.js")),
            "{:?}",
            skipped.warnings
        );
        assert_eq!(server.received().header("x-script"), None);

        // Without the `scripting` feature, `ScriptPolicy::Run` must fail loudly (never silently skip).
        #[cfg(not(feature = "scripting"))]
        {
            let mut run_runner = Runner::open(dir.path(), ScriptPolicy::Run).unwrap();
            let err = format!(
                "{:#}",
                run_runner
                    .run(Path::new("a.http"), &[], &no_cancel(), |_, _| {})
                    .unwrap_err()
            );
            assert!(err.contains("scripting support is not enabled"), "{err}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_sidecar_is_rejected_even_under_refuse_and_skip() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.http"), "GET http://127.0.0.1:1/never\n").unwrap();
        fs::write(dir.path().join("real.js"), "beforeEach(() => {});\n").unwrap();
        std::os::unix::fs::symlink(dir.path().join("real.js"), dir.path().join("a.http.js"))
            .unwrap();

        for policy in [ScriptPolicy::Run, ScriptPolicy::Skip, ScriptPolicy::Refuse] {
            let mut runner = Runner::open(dir.path(), policy).unwrap();
            let err = format!(
                "{:#}",
                runner
                    .run(Path::new("a.http"), &[], &no_cancel(), |_, _| {})
                    .unwrap_err()
            );
            assert!(err.contains("symlink"), "policy={policy:?}, err={err}");
        }
    }

    #[cfg(feature = "scripting")]
    #[test]
    fn scripting_vars_set_chaining_masking_and_stop_conditions() {
        let s1 = TestServer::start(200, "application/json", r#"{"secret":"tok-abc-123"}"#).unwrap();
        let s2 = TestServer::start(200, "text/plain", "ok").unwrap();

        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("chain.http"),
            format!(
                concat!(
                    "### One\n",
                    "# @name one\n",
                    "GET {}/one\n\n",
                    "### Two\n",
                    "# @name two\n",
                    "GET {}/two?tok={{{{session_token}}}}\n",
                ),
                s1.url, s2.url
            ),
        )
        .unwrap();
        fs::write(
            dir.path().join("chain.http.js"),
            r#"
request("one", {
  after(res) {
    vars.set("session_token", res.json().secret);
  },
});
request("two", {
  after(res) {
    test("status ok", () => {
      expect(res.status).toBe(200);
    });
  },
});
"#,
        )
        .unwrap();

        let mut runner = Runner::open(dir.path(), ScriptPolicy::Run).unwrap();
        let result = runner
            .run(Path::new("chain.http"), &[], &no_cancel(), |_, _| {})
            .unwrap();
        assert!(result.all_passed());
        assert_eq!(s2.received().path, "/two?tok=tok-abc-123");
        // Secret written by step 1's script is masked on both step 1 and step 2.
        assert!(
            !result.steps[0]
                .mask("val=tok-abc-123")
                .contains("tok-abc-123")
        );
        assert!(
            !result.steps[1]
                .mask(result.steps[1].effective_url.as_deref().unwrap())
                .contains("tok-abc-123")
        );

        // Failed test() stops batch.
        let s_fail = TestServer::start(200, "text/plain", "ok").unwrap();
        fs::write(
            dir.path().join("checks.http"),
            format!(
                "### Check\n# @name check\nGET {}/a\n\n### Second\nGET http://127.0.0.1:1/never\n",
                s_fail.url
            ),
        )
        .unwrap();
        fs::write(
            dir.path().join("checks.http.js"),
            "request('check', { after(res) { test('bad', () => expect(res.status).toBe(201)); } });\n",
        )
        .unwrap();
        let checks = runner
            .run(Path::new("checks.http"), &[], &no_cancel(), |_, _| {})
            .unwrap();
        assert!(checks.stopped_early);
        assert_eq!(checks.steps.len(), 1);
        assert_eq!(checks.steps[0].status, StepStatus::ChecksFailed);

        // req.abort() stops batch without network call.
        fs::write(
            dir.path().join("abort.http"),
            "### Abort\nGET http://127.0.0.1:1/never\n\n### Second\nGET http://127.0.0.1:1/never\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("abort.http.js"),
            "beforeEach((req) => req.abort('halt'));\n",
        )
        .unwrap();
        let aborted = runner
            .run(Path::new("abort.http"), &[], &no_cancel(), |_, _| {})
            .unwrap();
        assert!(aborted.stopped_early);
        assert_eq!(aborted.steps.len(), 1);
        assert_eq!(aborted.steps[0].status, StepStatus::Aborted);

        // Hook error stops batch.
        fs::write(
            dir.path().join("err.http"),
            "### Err\nGET http://127.0.0.1:1/never\n\n### Second\nGET http://127.0.0.1:1/never\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("err.http.js"),
            "beforeEach(() => { throw new Error('boom'); });\n",
        )
        .unwrap();
        let errored = runner
            .run(Path::new("err.http"), &[], &no_cancel(), |_, _| {})
            .unwrap();
        assert!(errored.stopped_early);
        assert_eq!(errored.steps.len(), 1);
        assert_eq!(errored.steps[0].status, StepStatus::ScriptError);

        // onError overlay is applied even when HTTP transport fails.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_addr = closed.local_addr().unwrap();
        drop(closed);
        fs::write(
            dir.path().join("onerror.http"),
            format!("### Down\nGET http://{closed_addr}/down\n"),
        )
        .unwrap();
        fs::write(
            dir.path().join("onerror.http.js"),
            "onError(() => { vars.set('from_err', 'saved'); });\n",
        )
        .unwrap();
        let on_err = runner
            .run(Path::new("onerror.http"), &[], &no_cancel(), |_, _| {})
            .unwrap();
        assert_eq!(on_err.steps[0].status, StepStatus::TransportError);
        assert_eq!(
            runner
                .session()
                .script_vars()
                .as_values_ref()
                .get("from_err")
                .map(String::as_str),
            Some("saved")
        );
    }

    #[test]
    fn truncate_utf8_bytes_respects_char_boundaries() {
        assert_eq!(truncate_utf8_bytes("hello", 10), ("hello", false));
        assert_eq!(truncate_utf8_bytes("hello", 5), ("hello", false));
        assert_eq!(truncate_utf8_bytes("hello", 3), ("hel", true));
        assert_eq!(truncate_utf8_bytes("hello", 0), ("", true));
        assert_eq!(truncate_utf8_bytes("", 0), ("", false));
        // '€' is 3 bytes (E2 82 AC); '🙂' is 4 bytes.
        assert_eq!(truncate_utf8_bytes("a€b", 1), ("a", true));
        assert_eq!(truncate_utf8_bytes("a€b", 2), ("a", true));
        assert_eq!(truncate_utf8_bytes("a€b", 3), ("a", true));
        assert_eq!(truncate_utf8_bytes("a€b", 4), ("a€", true));
        assert_eq!(truncate_utf8_bytes("🙂!", 3), ("", true));
        assert_eq!(truncate_utf8_bytes("🙂!", 4), ("🙂", true));
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::*;

    #[kani::proof]
    #[kani::unwind(12)]
    fn truncate_utf8_bytes_is_always_valid_and_maximal() {
        // Test across ASCII and multi-byte UTF-8 ("a€🙂", 8 bytes).
        let text = "a\u{20AC}\u{1F642}";
        let max_bytes: usize = kani::any();
        kani::assume(max_bytes <= 10);

        let (prefix, truncated) = truncate_utf8_bytes(text, max_bytes);
        assert!(prefix.len() <= max_bytes);
        assert!(prefix.len() <= text.len());
        assert!(text.is_char_boundary(prefix.len()));
        assert_eq!(truncated, text.len() > max_bytes);
        assert_eq!(prefix, &text[..prefix.len()]);
        if let Some(next_ch) = text[prefix.len()..].chars().next() {
            assert!(prefix.len() + next_ch.len_utf8() > max_bytes);
        }
    }
}
