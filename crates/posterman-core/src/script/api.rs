//! QuickJS host API, JSON-only boundary, secret-masked logging, and hook pipeline.

use super::{
    HookExecution, HookPhase, HookReport, LogEntry, LogLevel, MAX_LOG_BYTES, MAX_LOG_ENTRIES,
    MAX_SCRIPT_BODY_BYTES, OverlayOp, ScriptError, ScriptErrorKind, ScriptExecutionContext,
    ScriptOutcome, ScriptPlan, ScriptVars, TestResult,
    js::{self, InterruptController},
};
use crate::{
    env::{self, VarLayer},
    fs_safe, http, parser,
    response_ref::ResponseCache,
    workspace::PreparedRequest,
};
use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine as _;
use hmac::{Hmac, Mac};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use reqwest::Url;
use rquickjs::{CatchResultExt, Ctx, Exception, Function, Object, context::EvalOptions};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};

const PRELUDE_JS: &str = include_str!("prelude.js");
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;
const MAX_DETACHED_CANCELLED_WORKERS: usize = 4;

/// RFC 3986 unreserved characters left unencoded by `url.encode()`.
const URL_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// Tracks live scripted workers via weak references to their `cancel` flags so we can
/// count how many cancelled workers are still stuck terminating without blocking
/// normal concurrent callers (such as parallel tests).
struct DetachedWorkerTracker {
    live: Mutex<Vec<Weak<AtomicBool>>>,
    max_detached: usize,
}

impl DetachedWorkerTracker {
    const fn new(max_detached: usize) -> Self {
        Self {
            live: Mutex::new(Vec::new()),
            max_detached,
        }
    }

    fn register(&self, cancel: &Arc<AtomicBool>) -> Result<()> {
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut detached_cancelled = 0usize;
        live.retain(|weak| match weak.upgrade() {
            Some(flag) => {
                if flag.load(Ordering::Relaxed) {
                    detached_cancelled += 1;
                }
                true
            }
            None => false,
        });
        if detached_cancelled >= self.max_detached {
            bail!("Too many cancelled scripts are still terminating; wait a moment and try again");
        }
        live.push(Arc::downgrade(cancel));
        Ok(())
    }
}

static DETACHED_WORKERS: DetachedWorkerTracker =
    DetachedWorkerTracker::new(MAX_DETACHED_CANCELLED_WORKERS);

/// Spawn the request + script worker thread (`posterman-script`, 8 MiB stack) and invoke
/// `on_done` once the [`ScriptOutcome`] has been sent over the channel.
///
/// When `prepared.script` is `None`, executes HTTP directly without creating a QuickJS runtime.
pub fn spawn(
    prepared: PreparedRequest,
    cancel: Arc<AtomicBool>,
    on_done: impl FnOnce() + Send + 'static,
) -> Result<mpsc::Receiver<ScriptOutcome>> {
    // Keep a dedicated worker-owned cancel handle for the tracker so its `Weak` lives
    // exactly as long as the worker thread (even if the caller drops its own `Arc`).
    let worker_cancel = if prepared.script.is_some() {
        DETACHED_WORKERS.register(&cancel)?;
        Some(Arc::clone(&cancel))
    } else {
        None
    };
    let (sender, receiver) = mpsc::channel();
    std::thread::Builder::new()
        .name("posterman-script".into())
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || {
            let _tracked = worker_cancel;
            let outcome = execute_pipeline(prepared, cancel);
            let _ = sender.send(outcome);
            on_done();
        })
        .context("Could not start script worker")?;
    Ok(receiver)
}

/// Run the full request + script pipeline synchronously on the current thread.
fn execute_pipeline(prepared: PreparedRequest, cancel: Arc<AtomicBool>) -> ScriptOutcome {
    let Some(plan) = prepared.script else {
        let effective_method = prepared.request.method.clone();
        let effective_url = prepared.request.url.clone();
        let response = http::execute_resolved(&prepared.request, http::REQUEST_TIMEOUT, &cancel);
        return ScriptOutcome {
            response,
            report: None,
            overlay: Vec::new(),
            effective_method,
            effective_url,
        };
    };

    let exec_ctx = prepared
        .script_context
        .unwrap_or_else(|| ScriptExecutionContext {
            variables: env::Variables::from_layers_with_overlay(
                Default::default(),
                Default::default(),
                Default::default(),
                None,
                Default::default(),
                Default::default(),
            ),
            cached_responses: ResponseCache::default(),
            known_request_ids: BTreeSet::new(),
            file_var_names: BTreeSet::new(),
            accessed_process_vars: BTreeSet::new(),
            environment_label: None,
        });

    execute_with_script(
        prepared.request,
        prepared.name,
        prepared.request_id,
        prepared.file_path,
        plan,
        exec_ctx,
        cancel,
    )
}

struct HostState {
    script_filename: String,
    file_path: PathBuf,
    variables: env::Variables,
    cached_responses: ResponseCache,
    file_var_names: BTreeSet<String>,
    accessed_process_vars: BTreeSet<String>,
    working_overlay: ScriptVars,
    staged_overlay: Option<ScriptVars>,
    staged_ops: Vec<OverlayOp>,
    committed_ops: Vec<OverlayOp>,
    warned_shadowed: BTreeSet<String>,
    secret_mask_cache: Vec<String>,
    report: HookReport,
    log_bytes: usize,
    response_body: Option<Vec<u8>>,
}

impl HostState {
    fn new(
        script_filename: String,
        file_path: PathBuf,
        plan: &ScriptPlan,
        ctx: ScriptExecutionContext,
    ) -> Self {
        let mut working_overlay = ScriptVars::default();
        for (name, resolved) in ctx.variables.entries() {
            if resolved.layer == VarLayer::Script {
                let _ = working_overlay.set(name.clone(), resolved.value.clone());
            }
        }
        let mut state = Self {
            script_filename,
            file_path,
            variables: ctx.variables,
            cached_responses: ctx.cached_responses,
            file_var_names: ctx.file_var_names,
            accessed_process_vars: ctx.accessed_process_vars,
            working_overlay,
            staged_overlay: None,
            staged_ops: Vec::new(),
            committed_ops: Vec::new(),
            warned_shadowed: BTreeSet::new(),
            secret_mask_cache: Vec::new(),
            report: HookReport {
                script_path: Some(plan.path.clone()),
                ..HookReport::default()
            },
            log_bytes: 0,
            response_body: None,
        };
        state.refresh_secret_mask();
        state
    }

    fn active_overlay(&self) -> &ScriptVars {
        self.staged_overlay
            .as_ref()
            .unwrap_or(&self.working_overlay)
    }

    fn refresh_secret_mask(&mut self) {
        let overlay_values: BTreeMap<String, String> = self
            .active_overlay()
            .iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        self.secret_mask_cache = self
            .variables
            .secret_mask_values(&self.accessed_process_vars, &overlay_values);
    }

    fn begin_hook(&mut self) {
        self.staged_overlay = Some(self.working_overlay.clone());
        self.staged_ops.clear();
    }

    fn commit_hook(&mut self) {
        if let Some(staged) = self.staged_overlay.take() {
            self.working_overlay = staged;
        }
        self.commit_staged_ops();
    }

    /// Promote staged `vars.set` / `vars.unset` calls into the committed overlay.
    /// Used both for successful hooks and for writes made while the sidecar is evaluated
    /// (outside a per-hook transaction) after the file has loaded cleanly.
    fn commit_staged_ops(&mut self) {
        let ops = std::mem::take(&mut self.staged_ops);
        for op in ops {
            if let OverlayOp::Set { name, .. } = &op
                && self.file_var_names.contains(name)
                && self.warned_shadowed.insert(name.clone())
            {
                self.report.warnings.push(format!(
                    "Script variable '{name}' is shadowed by a file @{name} declaration"
                ));
            }
            self.committed_ops.push(op);
        }
        self.refresh_secret_mask();
    }

    fn rollback_hook(&mut self) {
        self.staged_overlay = None;
        self.staged_ops.clear();
        self.refresh_secret_mask();
    }

    fn mask(&self, text: &str) -> String {
        mask_secrets(text, &self.secret_mask_cache)
    }

    fn mask_error(&self, mut err: ScriptError) -> ScriptError {
        err.message = self.mask(&err.message);
        err
    }

    fn push_log(&mut self, level: LogLevel, raw_message: &str) {
        if self.report.logs.len() >= MAX_LOG_ENTRIES {
            self.report.logs_truncated = true;
            return;
        }
        let masked = self.mask(raw_message);
        if self.log_bytes.saturating_add(masked.len()) > MAX_LOG_BYTES {
            self.report.logs_truncated = true;
            return;
        }
        self.log_bytes = self.log_bytes.saturating_add(masked.len());
        self.report.logs.push(LogEntry {
            level,
            message: masked,
        });
    }

    fn var_get(&mut self, name: &str) -> Result<Option<String>> {
        if !env::is_valid_name(name) {
            bail!("Invalid variable name: {name}");
        }
        self.expand_from_variables(name)
    }

    fn expand_from_variables(&mut self, name: &str) -> Result<Option<String>> {
        let overlay = self.active_overlay().as_values_ref();
        let resolved = self.variables.get_expanded_with_responses_and_overlay(
            name,
            &self.file_path,
            &self.cached_responses,
            Some(overlay),
        )?;
        let Some((value, _layer, accessed_process)) = resolved else {
            return Ok(None);
        };
        let mut mask_dirty = false;
        for proc_name in accessed_process {
            if self.accessed_process_vars.insert(proc_name) {
                mask_dirty = true;
            }
        }
        if mask_dirty {
            self.refresh_secret_mask();
        }
        Ok(Some(value))
    }

    fn var_set(&mut self, name: String, value: String) -> Result<()> {
        let is_secret = env::is_secret_name(&name);
        if let Some(staged) = &mut self.staged_overlay {
            staged.set(name.clone(), value.clone())?;
        } else {
            self.working_overlay.set(name.clone(), value.clone())?;
        }
        self.staged_ops.push(OverlayOp::Set { name, value });
        if is_secret {
            self.refresh_secret_mask();
        }
        Ok(())
    }

    fn var_unset(&mut self, name: String) -> Result<()> {
        if !env::is_valid_name(&name) {
            bail!("Invalid variable name: {name}");
        }
        if let Some(staged) = &mut self.staged_overlay {
            staged.unset(&name);
        } else {
            self.working_overlay.unset(&name);
        }
        self.staged_ops.push(OverlayOp::Unset { name });
        Ok(())
    }

    fn record_test(&mut self, raw_json: &str) -> Result<()> {
        #[derive(Deserialize)]
        struct RawTest {
            name: String,
            passed: bool,
            error: Option<String>,
            stack: Option<String>,
        }
        let parsed: RawTest =
            serde_json::from_str(raw_json).context("Invalid test result payload")?;
        let location = parsed
            .stack
            .as_deref()
            .and_then(|stack| js::parse_stack_location(stack, Some(&self.script_filename)));
        let name = self.mask(&parsed.name);
        let error = parsed.error.map(|msg| self.mask(&msg));
        self.report.tests.push(TestResult {
            name,
            passed: parsed.passed,
            error,
            location,
        });
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectPayload {
    registered: bool,
    has_file_before: bool,
    has_file_after: bool,
    has_request_before: bool,
    has_request_after: bool,
    request_keys: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CtxPayload<'a> {
    file: String,
    request_id: Option<&'a str>,
    request_name: &'a str,
    env: Option<&'a str>,
}

#[derive(Serialize, Deserialize)]
struct RequestPayload {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ResponseMetaPayload<'a> {
    status: u16,
    reason: &'a str,
    url: &'a str,
    elapsed_ms: u64,
    headers: &'a [(String, String)],
    truncated: bool,
}

fn execute_with_script(
    initial_request: parser::Request,
    request_name: String,
    request_id: Option<String>,
    file_path: PathBuf,
    plan: ScriptPlan,
    exec_ctx: ScriptExecutionContext,
    cancel: Arc<AtomicBool>,
) -> ScriptOutcome {
    let mut effective_method = initial_request.method.clone();
    let mut effective_url = initial_request.url.clone();
    let script_filename = plan.posix_path();
    let known_request_ids = exec_ctx.known_request_ids.clone();
    let env_label = exec_ctx.environment_label.clone();

    let (_runtime, context, interrupt) = match js::runtime(plan.limits, Arc::clone(&cancel)) {
        Ok(parts) => parts,
        Err(err) => {
            let mut report = HookReport {
                script_path: Some(plan.path),
                ..HookReport::default()
            };
            report.hooks.push(HookExecution {
                phase: HookPhase::Load,
                elapsed: std::time::Duration::ZERO,
                error: Some(ScriptError::new(
                    ScriptErrorKind::Runtime,
                    format!("{err:#}"),
                )),
            });
            return ScriptOutcome {
                response: Err(err),
                report: Some(report),
                overlay: Vec::new(),
                effective_method,
                effective_url,
            };
        }
    };

    let host_state = Rc::new(RefCell::new(HostState::new(
        script_filename.clone(),
        file_path.clone(),
        &plan,
        exec_ctx,
    )));

    context.with(|ctx| -> ScriptOutcome {
        let bridge = match install_host_and_prelude(&ctx, Rc::clone(&host_state), &interrupt) {
            Ok(bridge) => bridge,
            Err(err) => {
                let mut state = host_state.borrow_mut();
                state.report.hooks.push(HookExecution {
                    phase: HookPhase::Load,
                    elapsed: std::time::Duration::ZERO,
                    error: Some(err.clone()),
                });
                return ScriptOutcome {
                    response: Err(anyhow!("{err}")),
                    report: Some(std::mem::take(&mut state.report)),
                    overlay: Vec::new(),
                    effective_method,
                    effective_url,
                };
            }
        };

        // 1. Evaluate sidecar source to register hooks via `posterman.script(...)`.
        interrupt.reset_deadline(plan.limits.timeout);
        let load_started = Instant::now();
        if let Err(err) =
            js::eval_with_filename::<()>(&ctx, &plan.source, &script_filename, &interrupt)
        {
            let mut state = host_state.borrow_mut();
            let err = state.mask_error(err);
            state.report.hooks.push(HookExecution {
                phase: HookPhase::Load,
                elapsed: load_started.elapsed(),
                error: Some(err.clone()),
            });
            return ScriptOutcome {
                response: Err(anyhow!("{err}")),
                report: Some(std::mem::take(&mut state.report)),
                overlay: Vec::new(),
                effective_method,
                effective_url,
            };
        }
        {
            let mut state = host_state.borrow_mut();
            // Writes made at module scope run outside a per-hook transaction, so commit them
            // once the file has evaluated successfully; a failed load discards them.
            state.commit_staged_ops();
            state.report.hooks.push(HookExecution {
                phase: HookPhase::Load,
                elapsed: load_started.elapsed(),
                error: None,
            });
        }

        // 2. Inspect registered hooks and emit diagnostics.
        interrupt.reset_deadline(plan.limits.timeout);
        let request_id_json =
            serde_json::to_string(&request_id).unwrap_or_else(|_| "null".to_owned());
        let inspect: InspectPayload = match call_bridge_json(
            &ctx,
            &bridge,
            "inspect",
            (request_id_json.clone(),),
            &script_filename,
            &interrupt,
        ) {
            Ok(parsed) => parsed,
            Err(err) => {
                let mut state = host_state.borrow_mut();
                let err = state.mask_error(err);
                state.report.hooks.push(HookExecution {
                    phase: HookPhase::Load,
                    elapsed: std::time::Duration::ZERO,
                    error: Some(err.clone()),
                });
                return ScriptOutcome {
                    response: Err(anyhow!("{err}")),
                    report: Some(std::mem::take(&mut state.report)),
                    overlay: Vec::new(),
                    effective_method,
                    effective_url,
                };
            }
        };

        if !inspect.registered {
            host_state.borrow_mut().report.warnings.push(
                "Sidecar script evaluated cleanly without calling posterman.script(...)".into(),
            );
        }
        for key in &inspect.request_keys {
            if !known_request_ids.contains(key) {
                host_state.borrow_mut().report.warnings.push(format!(
                    "Script defines hooks for unknown request '# @name {key}'"
                ));
            }
        }

        // 3. Initialize `req` and `ctx` from JSON snapshots.
        interrupt.reset_deadline(plan.limits.timeout);
        let ctx_json = serde_json::to_string(&CtxPayload {
            file: fs_safe::format_posix_path(&file_path),
            request_id: request_id.as_deref(),
            request_name: &request_name,
            env: env_label.as_deref(),
        })
        .expect("serialize ctx");
        let req_json = serde_json::to_string(&RequestPayload {
            method: initial_request.method.clone(),
            url: initial_request.url.clone(),
            headers: initial_request.headers.clone(),
            body: initial_request.body.clone(),
        })
        .expect("serialize req");

        if let Err(err) = call_bridge_void(
            &ctx,
            &bridge,
            "init",
            (ctx_json, req_json),
            &script_filename,
            &interrupt,
        ) {
            let mut state = host_state.borrow_mut();
            let err = state.mask_error(err);
            state.report.hooks.push(HookExecution {
                phase: HookPhase::Load,
                elapsed: std::time::Duration::ZERO,
                error: Some(err.clone()),
            });
            return ScriptOutcome {
                response: Err(anyhow!("{err}")),
                report: Some(std::mem::take(&mut state.report)),
                overlay: Vec::new(),
                effective_method,
                effective_url,
            };
        }

        // 4. Run file `before`, then request `before`.
        let before_steps = [
            (inspect.has_file_before, HookPhase::FileBefore, "file"),
            (
                inspect.has_request_before,
                HookPhase::RequestBefore,
                "request",
            ),
        ];
        for (enabled, phase, scope) in before_steps {
            if !enabled {
                continue;
            }
            if cancel.load(Ordering::Relaxed) {
                let mut state = host_state.borrow_mut();
                let err =
                    ScriptError::new(ScriptErrorKind::Cancelled, "Script execution was cancelled");
                state.report.hooks.push(HookExecution {
                    phase,
                    elapsed: std::time::Duration::ZERO,
                    error: Some(err.clone()),
                });
                return ScriptOutcome {
                    response: Err(anyhow!("{err}")),
                    report: Some(std::mem::take(&mut state.report)),
                    overlay: std::mem::take(&mut state.committed_ops),
                    effective_method,
                    effective_url,
                };
            }
            interrupt.reset_deadline(plan.limits.timeout);
            host_state.borrow_mut().begin_hook();
            let started = Instant::now();
            let hook_result = call_bridge_void(
                &ctx,
                &bridge,
                "runBefore",
                (scope.to_owned(), request_id_json.clone()),
                &script_filename,
                &interrupt,
            );
            let elapsed = started.elapsed();
            match hook_result {
                Ok(()) => {
                    let mut state = host_state.borrow_mut();
                    state.commit_hook();
                    state.report.hooks.push(HookExecution {
                        phase,
                        elapsed,
                        error: None,
                    });
                }
                Err(err) => {
                    let mut state = host_state.borrow_mut();
                    // Mask before rollback so secrets staged during the failing hook are masked too.
                    let err = state.mask_error(err);
                    state.rollback_hook();
                    if err.kind == ScriptErrorKind::Aborted {
                        state.report.aborted = Some(err.message.clone());
                    }
                    state.report.hooks.push(HookExecution {
                        phase,
                        elapsed,
                        error: Some(err.clone()),
                    });
                    return ScriptOutcome {
                        response: Err(anyhow!("{err}")),
                        report: Some(std::mem::take(&mut state.report)),
                        overlay: std::mem::take(&mut state.committed_ops),
                        effective_method,
                        effective_url,
                    };
                }
            }
        }

        if cancel.load(Ordering::Relaxed) {
            let mut state = host_state.borrow_mut();
            return ScriptOutcome {
                response: Err(anyhow!("Request cancelled")),
                report: Some(std::mem::take(&mut state.report)),
                overlay: std::mem::take(&mut state.committed_ops),
                effective_method,
                effective_url,
            };
        }

        // 5. Read final mutated request back as JSON and execute HTTP.
        interrupt.reset_deadline(plan.limits.timeout);
        let final_payload: RequestPayload = match call_bridge_json(
            &ctx,
            &bridge,
            "readRequest",
            (),
            &script_filename,
            &interrupt,
        ) {
            Ok(parsed) => parsed,
            Err(err) => {
                let mut state = host_state.borrow_mut();
                let err = state.mask_error(err);
                state.report.hooks.push(HookExecution {
                    phase: HookPhase::RequestBefore,
                    elapsed: std::time::Duration::ZERO,
                    error: Some(err.clone()),
                });
                return ScriptOutcome {
                    response: Err(anyhow!("{err}")),
                    report: Some(std::mem::take(&mut state.report)),
                    overlay: std::mem::take(&mut state.committed_ops),
                    effective_method,
                    effective_url,
                };
            }
        };
        effective_method = final_payload.method.clone();
        effective_url = final_payload.url.clone();
        let final_request = parser::Request {
            method: final_payload.method,
            url: final_payload.url,
            version: initial_request.version,
            headers: final_payload.headers,
            body: final_payload.body,
        };

        let http_result = http::execute_resolved(&final_request, http::REQUEST_TIMEOUT, &cancel);

        // 6. If cancelled during HTTP, skip `after` hooks and exit cleanly.
        if cancel.load(Ordering::Relaxed) {
            let mut state = host_state.borrow_mut();
            return ScriptOutcome {
                response: http_result,
                report: Some(std::mem::take(&mut state.report)),
                overlay: std::mem::take(&mut state.committed_ops),
                effective_method,
                effective_url,
            };
        }

        // 7. Install response metadata (body remains lazy in Rust) and run `after` hooks.
        let (res_meta_json, error_json) = match &http_result {
            Ok(response) => {
                let truncated = response.body.len() > MAX_SCRIPT_BODY_BYTES;
                host_state.borrow_mut().response_body = Some(response.body.clone());
                let meta = ResponseMetaPayload {
                    status: response.status,
                    reason: &response.reason,
                    url: &response.url,
                    elapsed_ms: response.elapsed.as_millis().min(u64::MAX as u128) as u64,
                    headers: &response.headers,
                    truncated,
                };
                (
                    serde_json::to_string(&meta).expect("serialize res meta"),
                    "null".to_owned(),
                )
            }
            Err(error) => {
                host_state.borrow_mut().response_body = None;
                let msg = format!("{error:#}");
                (
                    "null".to_owned(),
                    serde_json::to_string(&msg).expect("serialize error"),
                )
            }
        };

        interrupt.reset_deadline(plan.limits.timeout);
        if let Err(err) = call_bridge_void(
            &ctx,
            &bridge,
            "setResponse",
            (res_meta_json, error_json),
            &script_filename,
            &interrupt,
        ) {
            let mut state = host_state.borrow_mut();
            let err = state.mask_error(err);
            state.report.hooks.push(HookExecution {
                phase: HookPhase::RequestAfter,
                elapsed: std::time::Duration::ZERO,
                error: Some(err),
            });
            return ScriptOutcome {
                response: http_result,
                report: Some(std::mem::take(&mut state.report)),
                overlay: std::mem::take(&mut state.committed_ops),
                effective_method,
                effective_url,
            };
        }

        let after_steps = [
            (
                inspect.has_request_after,
                HookPhase::RequestAfter,
                "request",
            ),
            (inspect.has_file_after, HookPhase::FileAfter, "file"),
        ];
        for (enabled, phase, scope) in after_steps {
            if !enabled || cancel.load(Ordering::Relaxed) {
                continue;
            }
            interrupt.reset_deadline(plan.limits.timeout);
            host_state.borrow_mut().begin_hook();
            let started = Instant::now();
            let hook_result = call_bridge_void(
                &ctx,
                &bridge,
                "runAfter",
                (scope.to_owned(), request_id_json.clone()),
                &script_filename,
                &interrupt,
            );
            let elapsed = started.elapsed();
            match hook_result {
                Ok(()) => {
                    let mut state = host_state.borrow_mut();
                    state.commit_hook();
                    state.report.hooks.push(HookExecution {
                        phase,
                        elapsed,
                        error: None,
                    });
                }
                Err(err) => {
                    // An `after` error is recorded in `HookReport` and never hides `http_result`.
                    let mut state = host_state.borrow_mut();
                    let err = state.mask_error(err);
                    state.rollback_hook();
                    state.report.hooks.push(HookExecution {
                        phase,
                        elapsed,
                        error: Some(err),
                    });
                }
            }
        }

        let mut state = host_state.borrow_mut();
        ScriptOutcome {
            response: http_result,
            report: Some(std::mem::take(&mut state.report)),
            overlay: std::mem::take(&mut state.committed_ops),
            effective_method,
            effective_url,
        }
    })
}

fn check_host_interrupt<'js>(
    ctx: &Ctx<'js>,
    interrupt: &InterruptController,
) -> rquickjs::Result<()> {
    if interrupt.should_interrupt() {
        return Err(Exception::throw_internal(ctx, "interrupted"));
    }
    Ok(())
}

fn install_host_and_prelude<'js>(
    ctx: &Ctx<'js>,
    state: Rc<RefCell<HostState>>,
    interrupt: &InterruptController,
) -> std::result::Result<Object<'js>, ScriptError> {
    let host = Object::new(ctx.clone())
        .catch(ctx)
        .map_err(|caught| js::map_caught_error(caught, None, interrupt))?;

    // version()
    let int = interrupt.clone();
    host.set(
        "version",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>| -> rquickjs::Result<String> {
                check_host_interrupt(&ctx, &int)?;
                Ok(env!("CARGO_PKG_VERSION").to_owned())
            },
        )
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?,
    )
    .catch(ctx)
    .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    // log(level, message)
    let st = Rc::clone(&state);
    let int = interrupt.clone();
    host.set(
        "log",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, level: String, message: String| -> rquickjs::Result<()> {
                check_host_interrupt(&ctx, &int)?;
                let level = match level.as_str() {
                    "warn" => LogLevel::Warn,
                    "error" => LogLevel::Error,
                    _ => LogLevel::Log,
                };
                st.borrow_mut().push_log(level, &message);
                Ok(())
            },
        )
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?,
    )
    .catch(ctx)
    .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    // varGet(name) -> JSON string or "null"
    let st = Rc::clone(&state);
    let int = interrupt.clone();
    host.set(
        "varGet",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, name: String| -> rquickjs::Result<String> {
                check_host_interrupt(&ctx, &int)?;
                match st.borrow_mut().var_get(&name) {
                    Ok(val) => Ok(serde_json::to_string(&val).unwrap_or_else(|_| "null".into())),
                    Err(err) => Err(Exception::throw_message(&ctx, &format!("{err:#}"))),
                }
            },
        )
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?,
    )
    .catch(ctx)
    .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    // varSet(name, value)
    let st = Rc::clone(&state);
    let int = interrupt.clone();
    host.set(
        "varSet",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, name: String, value: String| -> rquickjs::Result<()> {
                check_host_interrupt(&ctx, &int)?;
                st.borrow_mut()
                    .var_set(name, value)
                    .map_err(|err| Exception::throw_message(&ctx, &format!("{err:#}")))
            },
        )
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?,
    )
    .catch(ctx)
    .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    // varUnset(name)
    let st = Rc::clone(&state);
    let int = interrupt.clone();
    host.set(
        "varUnset",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, name: String| -> rquickjs::Result<()> {
                check_host_interrupt(&ctx, &int)?;
                st.borrow_mut()
                    .var_unset(name)
                    .map_err(|err| Exception::throw_message(&ctx, &format!("{err:#}")))
            },
        )
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?,
    )
    .catch(ctx)
    .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    // urlQuery(json) -> JSON
    let int = interrupt.clone();
    host.set(
        "urlQuery",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, raw_json: String| -> rquickjs::Result<String> {
                check_host_interrupt(&ctx, &int)?;
                handle_url_query(&raw_json)
                    .map_err(|err| Exception::throw_message(&ctx, &format!("{err:#}")))
            },
        )
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?,
    )
    .catch(ctx)
    .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    // resText() -> String (lazy body accessor capped at 8 MiB)
    let st = Rc::clone(&state);
    let int = interrupt.clone();
    host.set(
        "resText",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>| -> rquickjs::Result<String> {
                check_host_interrupt(&ctx, &int)?;
                let borrowed = st.borrow();
                let Some(bytes) = &borrowed.response_body else {
                    return Err(Exception::throw_message(&ctx, "No response body available"));
                };
                Ok(decode_script_body(bytes))
            },
        )
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?,
    )
    .catch(ctx)
    .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    // recordTest(json)
    let st = Rc::clone(&state);
    let int = interrupt.clone();
    host.set(
        "recordTest",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, raw_json: String| -> rquickjs::Result<()> {
                check_host_interrupt(&ctx, &int)?;
                st.borrow_mut()
                    .record_test(&raw_json)
                    .map_err(|err| Exception::throw_message(&ctx, &format!("{err:#}")))
            },
        )
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?,
    )
    .catch(ctx)
    .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    // cryptoUuid()
    let int = interrupt.clone();
    host.set(
        "cryptoUuid",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>| -> rquickjs::Result<String> {
                check_host_interrupt(&ctx, &int)?;
                Ok(uuid::Uuid::new_v4().to_string())
            },
        )
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?,
    )
    .catch(ctx)
    .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    // cryptoSha256(text)
    let int = interrupt.clone();
    host.set(
        "cryptoSha256",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, text: String| -> rquickjs::Result<String> {
                check_host_interrupt(&ctx, &int)?;
                let digest = Sha256::digest(text.as_bytes());
                Ok(hex_lower(&digest))
            },
        )
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?,
    )
    .catch(ctx)
    .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    // cryptoHmacSha256(key, text)
    let int = interrupt.clone();
    host.set(
        "cryptoHmacSha256",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, key: String, text: String| -> rquickjs::Result<String> {
                check_host_interrupt(&ctx, &int)?;
                type HmacSha256 = Hmac<Sha256>;
                let mut mac = HmacSha256::new_from_slice(key.as_bytes())
                    .map_err(|err| Exception::throw_message(&ctx, &err.to_string()))?;
                mac.update(text.as_bytes());
                Ok(hex_lower(&mac.finalize().into_bytes()))
            },
        )
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?,
    )
    .catch(ctx)
    .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    // base64Encode(text)
    let int = interrupt.clone();
    host.set(
        "base64Encode",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, text: String| -> rquickjs::Result<String> {
                check_host_interrupt(&ctx, &int)?;
                Ok(base64::engine::general_purpose::STANDARD.encode(text.as_bytes()))
            },
        )
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?,
    )
    .catch(ctx)
    .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    // base64Decode(text)
    let int = interrupt.clone();
    host.set(
        "base64Decode",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, text: String| -> rquickjs::Result<String> {
                check_host_interrupt(&ctx, &int)?;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(text.as_bytes())
                    .map_err(|err| {
                        Exception::throw_type(&ctx, &format!("Invalid base64: {err}"))
                    })?;
                String::from_utf8(bytes)
                    .map_err(|err| Exception::throw_type(&ctx, &format!("Invalid UTF-8: {err}")))
            },
        )
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?,
    )
    .catch(ctx)
    .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    // urlEncode(text)
    let int = interrupt.clone();
    host.set(
        "urlEncode",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, text: String| -> rquickjs::Result<String> {
                check_host_interrupt(&ctx, &int)?;
                Ok(utf8_percent_encode(&text, URL_ENCODE_SET).to_string())
            },
        )
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?,
    )
    .catch(ctx)
    .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    // urlDecode(text)
    let int = interrupt.clone();
    host.set(
        "urlDecode",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, text: String| -> rquickjs::Result<String> {
                check_host_interrupt(&ctx, &int)?;
                percent_decode_str(&text)
                    .decode_utf8()
                    .map(|cow| cow.into_owned())
                    .map_err(|err| {
                        Exception::throw_type(
                            &ctx,
                            &format!("Invalid percent-encoded UTF-8: {err}"),
                        )
                    })
            },
        )
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?,
    )
    .catch(ctx)
    .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    // now() -> UTC epoch ms
    let int = interrupt.clone();
    host.set(
        "now",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> rquickjs::Result<f64> {
            check_host_interrupt(&ctx, &int)?;
            let millis = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            Ok(millis as f64)
        })
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?,
    )
    .catch(ctx)
    .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    ctx.globals()
        .set("__posterman_host", host)
        .catch(ctx)
        .map_err(|c| js::map_caught_error(c, None, interrupt))?;

    let mut options = EvalOptions::default();
    options.global = true;
    options.strict = true;
    options.filename = Some("<posterman-prelude>".into());
    ctx.eval_with_options::<Object<'js>, _>(PRELUDE_JS, options)
        .catch(ctx)
        .map_err(|caught| js::map_caught_error(caught, None, interrupt))
}

fn call_bridge_void<'js, A: rquickjs::function::IntoArgs<'js>>(
    ctx: &Ctx<'js>,
    bridge: &Object<'js>,
    method: &str,
    args: A,
    filename: &str,
    interrupt: &InterruptController,
) -> std::result::Result<(), ScriptError> {
    let func: Function<'js> = bridge
        .get(method)
        .catch(ctx)
        .map_err(|caught| js::map_caught_error(caught, Some(filename), interrupt))?;
    func.call::<_, ()>(args)
        .catch(ctx)
        .map_err(|caught| js::map_caught_error(caught, Some(filename), interrupt))
}

fn call_bridge_json<'js, A: rquickjs::function::IntoArgs<'js>, T: serde::de::DeserializeOwned>(
    ctx: &Ctx<'js>,
    bridge: &Object<'js>,
    method: &str,
    args: A,
    filename: &str,
    interrupt: &InterruptController,
) -> std::result::Result<T, ScriptError> {
    let func: Function<'js> = bridge
        .get(method)
        .catch(ctx)
        .map_err(|caught| js::map_caught_error(caught, Some(filename), interrupt))?;
    let raw: String = func
        .call(args)
        .catch(ctx)
        .map_err(|caught| js::map_caught_error(caught, Some(filename), interrupt))?;
    serde_json::from_str(&raw).map_err(|err| {
        ScriptError::new(
            ScriptErrorKind::Runtime,
            format!("Invalid bridge JSON from {method}: {err}"),
        )
    })
}

fn handle_url_query(raw_json: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct QueryOp {
        op: String,
        url: String,
        name: String,
        value: Option<String>,
    }
    let req: QueryOp = serde_json::from_str(raw_json).context("Invalid query op payload")?;
    let mut parsed =
        Url::parse(&req.url).context("Invalid URL; use an absolute http:// or https:// URL")?;
    match req.op.as_str() {
        "get" => {
            let found = parsed
                .query_pairs()
                .find(|(k, _)| k.as_ref() == req.name)
                .map(|(_, v)| v.into_owned());
            Ok(serde_json::to_string(&found)?)
        }
        "set" => {
            let new_val = req.value.unwrap_or_default();
            let mut pairs: Vec<(String, String)> = parsed
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            let mut replaced = false;
            let mut next = Vec::with_capacity(pairs.len() + 1);
            for (k, v) in pairs.drain(..) {
                if k == req.name {
                    if !replaced {
                        next.push((req.name.clone(), new_val.clone()));
                        replaced = true;
                    }
                } else {
                    next.push((k, v));
                }
            }
            if !replaced {
                next.push((req.name, new_val));
            }
            {
                let mut serializer = parsed.query_pairs_mut();
                serializer.clear();
                for (k, v) in &next {
                    serializer.append_pair(k, v);
                }
            }
            Ok(serde_json::to_string(parsed.as_str())?)
        }
        "remove" => {
            let remaining: Vec<(String, String)> = parsed
                .query_pairs()
                .filter(|(k, _)| k.as_ref() != req.name)
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            if remaining.is_empty() {
                parsed.set_query(None);
            } else {
                let mut serializer = parsed.query_pairs_mut();
                serializer.clear();
                for (k, v) in &remaining {
                    serializer.append_pair(k, v);
                }
            }
            Ok(serde_json::to_string(parsed.as_str())?)
        }
        other => bail!("Unsupported query operation: {other}"),
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn decode_script_body(bytes: &[u8]) -> String {
    let mut end = bytes.len().min(MAX_SCRIPT_BODY_BYTES);
    if bytes.len() > MAX_SCRIPT_BODY_BYTES {
        // Avoid cutting in the middle of a multi-byte UTF-8 character at the truncation cap.
        let mut back = 0;
        while end > 0 && back < 3 && (bytes[end] & 0b1100_0000) == 0b1000_0000 {
            end -= 1;
            back += 1;
        }
    }
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn mask_secrets(text: &str, secrets: &[String]) -> String {
    if secrets.is_empty() || text.is_empty() {
        return text.to_owned();
    }
    let mut masked = text.to_owned();
    for secret in secrets {
        if masked.contains(secret.as_str()) {
            masked = masked.replace(secret.as_str(), "***");
        }
    }
    masked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{test_support::TestServer, workspace::Workspace};
    use std::{fs, path::Path, time::Duration};

    fn run_outcome(prepared: PreparedRequest, cancel: Arc<AtomicBool>) -> ScriptOutcome {
        spawn(prepared, cancel, || {})
            .expect("spawn script worker")
            .recv_timeout(Duration::from_secs(10))
            .expect("receive outcome")
    }

    #[test]
    fn before_mutations_helpers_query_and_set_json_reach_server() {
        let server = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("users.http"),
            format!(
                "### Create\n# @name create\nGET {}/items?drop=1&keep=yes\nX-Old: bye\n",
                server.url
            ),
        )
        .unwrap();
        fs::write(
            dir.path().join("users.http.js"),
            r#"
posterman.script({
  before(req, ctx) {
    req.setHeader("X-File-Hook", "1");
    ctx.run.started = true;
  },
  requests: {
    create: {
      before(req, ctx) {
        expect(ctx.run.started).toBe(true);
        expect(req.query("keep")).toBe("yes");
        req.method = "POST";
        req.setQuery("tag", "a b");
        req.removeQuery("drop");
        req.removeHeader("X-Old");
        req.addHeader("X-Multi", "first");
        req.addHeader("X-Multi", "second");
        expect(req.allHeaders("x-multi")).toEqual(["first", "second"]);
        // Frozen headers reject direct assignment in strict mode.
        let threwHeaders = false;
        try { req.headers["x-hack"] = "nope"; } catch (_) { threwHeaders = true; }
        expect(threwHeaders).toBe(true);
        // Sealed req rejects unknown properties.
        let threwUnknown = false;
        try { req.unknownProp = 123; } catch (_) { threwUnknown = true; }
        expect(threwUnknown).toBe(true);

        const hash = crypto.sha256("hello");
        const mac = crypto.hmacSha256("k", "hello");
        const uid = crypto.uuid();
        const b64 = base64.encode("hi!");
        expect(base64.decode(b64)).toBe("hi!");
        expect(url.decode(url.encode("a b/c?d=1"))).toBe("a b/c?d=1");
        expect(now()).toBeGreaterThan(1_000_000_000_000);
        req.setHeader("X-Hash", hash);
        req.setHeader("X-Mac", mac);
        req.setHeader("X-Uid", uid);
        req.setJson({ literal: "{{not_expanded}}", name: "Ada" });
        expect(req.header("Content-Type")).toBe("application/json");
      },
      after(req, res, ctx) {
        expect(res.status).toBe(200);
        expect(res.json()).toEqual({ ok: true });
        expect(res.truncated).toBe(false);
        expect(ctx.error).toBe(null);
      },
    },
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("users.http")).unwrap();
        let prepared = ws.prepare_request().unwrap();
        let outcome = run_outcome(prepared, Arc::new(AtomicBool::new(false)));

        let response = outcome.response.expect("http response");
        assert_eq!(response.status, 200);
        assert_eq!(outcome.effective_method, "POST");
        assert!(outcome.effective_url.contains("keep=yes"));
        assert!(
            outcome.effective_url.contains("tag=a+b")
                || outcome.effective_url.contains("tag=a%20b")
        );
        assert!(!outcome.effective_url.contains("drop="));

        let report = outcome.report.expect("hook report");
        assert!(!report.has_failures(), "report={report:?}");
        assert_eq!(report.hooks.len(), 4); // load, file before, request before, request after

        let received = server.received();
        assert_eq!(received.method, "POST");
        assert_eq!(received.header("x-file-hook"), Some("1"));
        assert_eq!(received.header("x-old"), None);
        assert_eq!(received.header("content-type"), Some("application/json"));
        assert_eq!(
            received.header("x-hash"),
            Some("2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824")
        );
        assert_eq!(
            received.header("x-mac"),
            Some("406e4b43f87095aa86ca6299d25e875921fefa180f02043bb29bec5681c0c2d0")
        );
        let multi: Vec<&str> = received
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("x-multi"))
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(multi, ["first", "second"]);
        assert_eq!(
            received.body,
            r#"{"literal":"{{not_expanded}}","name":"Ada"}"#
        );
    }

    #[test]
    fn req_abort_produces_no_network_call() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();

        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("abort.http"),
            format!("GET http://{addr}/never\n"),
        )
        .unwrap();
        fs::write(
            dir.path().join("abort.http.js"),
            r#"
posterman.script({
  before(req) {
    log("about to abort");
    req.abort("missing precondition");
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("abort.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );

        assert!(outcome.response.is_err());
        let report = outcome.report.unwrap();
        assert_eq!(report.aborted.as_deref(), Some("missing precondition"));
        assert_eq!(report.logs.len(), 1);
        assert_eq!(report.logs[0].message, "about to abort");
        assert_eq!(report.first_error().unwrap().kind, ScriptErrorKind::Aborted);
        // No connection was attempted.
        assert!(matches!(
            listener.accept(),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock
        ));
    }

    #[test]
    fn module_scope_vars_set_is_committed_and_visible_to_hooks() {
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("module.http"),
            format!("GET {}/module\n", server.url),
        )
        .unwrap();
        fs::write(
            dir.path().join("module.http.js"),
            r#"
vars.set("module_scope", "kept");
posterman.script({
  before(req) {
    expect(vars.get("module_scope")).toBe("kept");
    vars.set("from_hook", "hook-value");
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        let root = ws.root().unwrap().to_path_buf();
        ws.select(Path::new("module.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );

        assert!(outcome.response.is_ok());
        assert!(
            outcome.overlay.contains(&OverlayOp::Set {
                name: "module_scope".into(),
                value: "kept".into(),
            }),
            "overlay={:?}",
            outcome.overlay
        );
        assert!(outcome.overlay.contains(&OverlayOp::Set {
            name: "from_hook".into(),
            value: "hook-value".into(),
        }));
        let report = outcome.report.unwrap();
        assert!(!report.has_failures(), "report={report:?}");

        ws.apply_script_overlay(&root, None, &outcome.overlay)
            .unwrap();
        assert_eq!(ws.script_vars().get("module_scope"), Some("kept"));
        assert_eq!(ws.script_vars().get("from_hook"), Some("hook-value"));
    }

    #[test]
    fn vars_get_expands_file_and_env_values_against_live_overlay() {
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "envBase=env-{{token}}\n").unwrap();
        fs::write(
            dir.path().join("flow.http"),
            format!("@base = pre-{{{{token}}}}\nGET {}/flow\n", server.url),
        )
        .unwrap();
        fs::write(
            dir.path().join("flow.http.js"),
            r#"
posterman.script({
  before() {
    expect(vars.get("token")).toBe("old");
    vars.set("token", "new");
    expect(vars.get("token")).toBe("new");
    // Nested references in file @var and environment values must use the live overlay,
    // not the overlay snapshot captured when the send started.
    expect(vars.get("base")).toBe("pre-new");
    expect(vars.get("envBase")).toBe("env-new");
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        let root = ws.root().unwrap().to_path_buf();
        ws.apply_script_overlay(
            &root,
            Some(Path::new("env/dev.env")),
            &[OverlayOp::Set {
                name: "token".into(),
                value: "old".into(),
            }],
        )
        .unwrap();
        ws.select(Path::new("flow.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );

        assert!(outcome.response.is_ok());
        let report = outcome.report.unwrap();
        assert!(!report.has_failures(), "report={report:?}");
    }

    #[test]
    fn test_blocks_continue_after_failure_and_after_error_preserves_response() {
        let server = TestServer::start(
            201,
            "application/json",
            r#"{"id":"u1","items":[1,2,3],"tag":"beta"}"#,
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("checks.http"),
            format!("### Check\n# @name check\nGET {}/check\n", server.url),
        )
        .unwrap();
        fs::write(
            dir.path().join("checks.http.js"),
            r#"
posterman.script({
  requests: {
    check: {
      after(req, res) {
        const body = res.json();
        test("passes rich matchers", () => {
          expect(res.status).toBeOneOf([200, 201]);
          expect(res.status).not.toBe(404);
          expect(body).toHaveKey("id");
          expect(body.items).toHaveLength(3);
          expect(body.items).toContain(2);
          expect(body.tag).toMatch(/^be/);
          expect(res.elapsedMs).toBeLessThan(10_000);
          expect(body.items).toBeType("array");
          expect(body.id).toBeTruthy();
        });
        test("fails cleanly", () => {
          expect(res.status).toBe(500);
        });
        test("still runs after previous failure", () => {
          expect(body.id).toBe("u1");
        });
        // Bare expect fails fast at the end without hiding the response.
        expect(body.tag).toBe("prod");
      },
    },
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("checks.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );

        let response = outcome
            .response
            .expect("response must stay visible on after error");
        assert_eq!(response.status, 201);
        let report = outcome.report.unwrap();
        assert_eq!(report.tests.len(), 3);
        assert!(report.tests[0].passed);
        assert!(!report.tests[1].passed);
        assert_eq!(
            report.tests[1].location.as_ref().map(|l| l.file.as_str()),
            Some("checks.http.js")
        );
        assert!(report.tests[2].passed);
        let err = report.first_error().expect("bare expect failure recorded");
        assert_eq!(err.kind, ScriptErrorKind::Assertion);
        assert_eq!(
            err.location.as_ref().map(|l| l.file.as_str()),
            Some("checks.http.js")
        );
    }

    #[test]
    fn network_error_reaches_after_hooks_with_null_res_and_ctx_error() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener); // Closed port -> immediate connection refused.

        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("net.http"),
            format!("GET http://{addr}/down\n"),
        )
        .unwrap();
        fs::write(
            dir.path().join("net.http.js"),
            r#"
posterman.script({
  after(req, res, ctx) {
    expect(res).toBe(null);
    expect(ctx.error).toBeType("string");
    log("saw error: " + ctx.error);
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("net.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );

        assert!(outcome.response.is_err());
        let report = outcome.report.unwrap();
        assert!(!report.has_failures(), "report={report:?}");
        assert_eq!(report.logs.len(), 1);
        assert!(report.logs[0].message.starts_with("saw error: "));
    }

    #[test]
    fn transactional_vars_staging_response_ref_expansion_and_diagnostics() {
        let server = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("flow.http"),
            format!(
                "@shadowed = from-file\n@cachedTok = {{{{login.response.body.access_token}}}}\n\n### Login\n# @name login\nGET {}/login\n\n### Run\n# @name run\nGET {}/run\n",
                server.url, server.url
            ),
        )
        .unwrap();
        fs::write(
            dir.path().join("flow.http.js"),
            r#"
posterman.script({
  before() {
    // Reads @cachedTok expanded via ResponseCache snapshot.
    expect(vars.require("cachedTok")).toBe("jwt-from-cache");
    vars.set("staged_ok", "committed");
    expect(vars.get("staged_ok")).toBe("committed");
    vars.set("shadowed", "from-script");
  },
  requests: {
    run: {
      after() {
        // Throws after writing -> staged write must roll back!
        vars.set("rolled_back", "should-not-commit");
        expect(vars.get("rolled_back")).toBe("should-not-commit");
        throw new Error("boom in after");
      },
    },
    typo_name: {
      before() {},
    },
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        let root = ws.root().unwrap().to_path_buf();
        ws.record_named_response(
            &root,
            None,
            PathBuf::from("flow.http"),
            "login".into(),
            &crate::http::HttpResponse {
                status: 200,
                reason: "OK".into(),
                url: format!("{}/login", server.url),
                elapsed: Duration::ZERO,
                headers: vec![],
                body: br#"{"access_token":"jwt-from-cache"}"#.to_vec(),
                pretty_json: None,
                json_tree: None,
                format: crate::response_format::ResponseFormat::Plain,
                prepared: None,
            },
        );
        ws.select(Path::new("flow.http")).unwrap();
        let prepared = ws.prepare_request_by_index(1).unwrap();
        let outcome = run_outcome(prepared, Arc::new(AtomicBool::new(false)));

        assert!(outcome.response.is_ok());
        // `before` committed `staged_ok` and `shadowed`, while `after`'s `rolled_back` was discarded.
        assert!(outcome.overlay.contains(&OverlayOp::Set {
            name: "staged_ok".into(),
            value: "committed".into(),
        }));
        assert!(!outcome.overlay.iter().any(|op| matches!(
            op,
            OverlayOp::Set { name, .. } if name == "rolled_back"
        )));

        let report = outcome.report.unwrap();
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("unknown request '# @name typo_name'")),
            "warnings={:?}",
            report.warnings
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("shadowed by a file @shadowed")),
            "warnings={:?}",
            report.warnings
        );
    }

    #[test]
    fn rejects_async_hooks_duplicate_script_calls_and_warns_when_unregistered() {
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.http"), format!("GET {}/a\n", server.url)).unwrap();

        // 1. Async hook rejected.
        fs::write(
            dir.path().join("a.http.js"),
            "posterman.script({ async before() {} });\n",
        )
        .unwrap();
        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("a.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_err());
        assert!(
            outcome
                .report
                .unwrap()
                .first_error()
                .unwrap()
                .message
                .contains("Async")
        );

        // 2. Calling posterman.script twice rejected.
        fs::write(
            dir.path().join("a.http.js"),
            "posterman.script({});\nposterman.script({});\n",
        )
        .unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_err());
        assert!(
            outcome
                .report
                .unwrap()
                .first_error()
                .unwrap()
                .message
                .contains("only be called once")
        );

        // 3. Evaluating cleanly without calling posterman.script produces a warning and still sends.
        fs::write(dir.path().join("a.http.js"), "const x = 1 + 1;\n").unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_ok());
        assert!(
            outcome
                .report
                .unwrap()
                .warnings
                .iter()
                .any(|w| w.contains("without calling posterman.script"))
        );
    }

    #[test]
    fn secret_masking_and_log_and_overlay_caps_work() {
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(".env.local"),
            "local_api_secret=my-super-local-secret\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("mask.http"),
            format!("GET {}/mask\n", server.url),
        )
        .unwrap();
        fs::write(
            dir.path().join("mask.http.js"),
            r#"
posterman.script({
  before() {
    const localVal = vars.require("local_api_secret");
    vars.set("session_token", "script-bearer-xyz");
    vars.set("plain_note", "hello-world");
    log("local=" + localVal + " tok=" + vars.get("session_token") + " note=" + vars.get("plain_note"));
    for (let i = 0; i < 300; i += 1) {
      log("line " + i);
    }
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("mask.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_ok());
        let report = outcome.report.unwrap();
        assert_eq!(report.logs.len(), MAX_LOG_ENTRIES);
        assert!(report.logs_truncated);
        assert_eq!(report.logs[0].message, "local=*** tok=*** note=hello-world");
        assert!(!report.logs[0].message.contains("my-super-local-secret"));
        assert!(!report.logs[0].message.contains("script-bearer-xyz"));

        // ScriptVars cap enforcement (64 entries).
        let mut vars = ScriptVars::default();
        for i in 0..super::super::MAX_SCRIPT_VARS_ENTRIES {
            vars.set(format!("v{i}"), "ok".into()).unwrap();
        }
        assert!(vars.set("overflow".into(), "no".into()).is_err());
    }

    #[test]
    fn cancel_interrupts_host_callback_loop_and_skips_after_hooks() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("loop.http"),
            "GET http://127.0.0.1:1/never\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("loop.http.js"),
            r#"
// @timeout 80
posterman.script({
  before() {
    while (true) {
      crypto.sha256("payload");
    }
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("loop.http")).unwrap();
        let started = Instant::now();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_err());
        assert_eq!(
            outcome.report.unwrap().first_error().unwrap().kind,
            ScriptErrorKind::Timeout
        );
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "host callback loop should stop promptly, took {:?}",
            started.elapsed()
        );

        // Also verify cancelling before/during HTTP skips `after` hooks.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        let server = std::thread::spawn(move || {
            use std::io::{BufRead, BufReader, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            cancel_bg.store(true, Ordering::Relaxed);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        });
        fs::write(
            dir.path().join("skip.http"),
            format!("GET http://{addr}/skip\n"),
        )
        .unwrap();
        fs::write(
            dir.path().join("skip.http.js"),
            r#"
posterman.script({
  after() {
    log("after-should-not-run");
  },
});
"#,
        )
        .unwrap();
        ws.select(Path::new("skip.http")).unwrap();
        let outcome = run_outcome(ws.prepare_request().unwrap(), cancel);
        server.join().unwrap();
        let report = outcome.report.unwrap();
        assert!(
            report.logs.is_empty(),
            "after hook should have been skipped: {report:?}"
        );
    }

    #[test]
    fn target_example_login_then_create_user_end_to_end() {
        let login_server =
            TestServer::start(200, "application/json", r#"{"access_token":"tok-abc-123"}"#)
                .unwrap();
        let create_server =
            TestServer::start(201, "application/json", r#"{"id":"usr_42","name":"Ada"}"#).unwrap();

        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("users.http"),
            format!(
                "### Login\n# @name login\nPOST {}/login\n\n### Create user\n# @name create_user\nPOST {}/users\n",
                login_server.url, create_server.url
            ),
        )
        .unwrap();
        fs::write(
            dir.path().join("users.http.js"),
            r#"
// @timeout 1500
posterman.script({
  before(req) {
    req.setHeader("Accept", "application/json");
  },
  after(req, res, ctx) {
    log(`${req.method} ${req.url} -> ${res ? res.status : ctx.error}`);
  },
  requests: {
    login: {
      after(req, res) {
        test("returns access token", () => {
          expect(res.status).toBe(200);
          expect(res.json().access_token).toBeType("string");
        });
        vars.set("token", res.json().access_token);
      },
    },
    create_user: {
      before(req) {
        req.setHeader("Authorization", `Bearer ${vars.require("token")}`);
        req.setJson({ name: "Ada", role: "admin" });
      },
      after(req, res) {
        test("returns created user", () => {
          expect(res.status).toBeOneOf([200, 201]);
          expect(res.json().id).toBeTruthy();
        });
        vars.set("last_user_id", res.json().id);
      },
    },
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("users.http")).unwrap();
        let root = ws.root().unwrap().to_path_buf();

        // 1. Run login
        let login_outcome = run_outcome(
            ws.prepare_request_by_index(0).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(login_outcome.response.unwrap().status, 200);
        let login_report = login_outcome.report.unwrap();
        assert_eq!(login_report.passed_count(), 1);
        assert_eq!(login_report.failed_test_count(), 0);
        ws.apply_script_overlay(&root, None, &login_outcome.overlay)
            .unwrap();
        assert_eq!(ws.script_vars().get("token"), Some("tok-abc-123"));

        // 2. Run create_user using token set by login
        let create_outcome = run_outcome(
            ws.prepare_request_by_index(1).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(create_outcome.response.unwrap().status, 201);
        let create_report = create_outcome.report.unwrap();
        assert_eq!(create_report.passed_count(), 1);
        assert_eq!(create_report.failed_test_count(), 0);
        ws.apply_script_overlay(&root, None, &create_outcome.overlay)
            .unwrap();
        assert_eq!(ws.script_vars().get("last_user_id"), Some("usr_42"));

        let received = create_server.received();
        assert_eq!(received.header("accept"), Some("application/json"));
        assert_eq!(received.header("authorization"), Some("Bearer tok-abc-123"));
        assert_eq!(received.header("content-type"), Some("application/json"));
        assert_eq!(received.body, r#"{"name":"Ada","role":"admin"}"#);
    }

    #[test]
    fn detached_worker_cap_refuses_excess_cancelled_script_workers() {
        let tracker = DetachedWorkerTracker::new(MAX_DETACHED_CANCELLED_WORKERS);
        let mut live_flags = Vec::new();
        for _ in 0..MAX_DETACHED_CANCELLED_WORKERS {
            let flag = Arc::new(AtomicBool::new(false));
            tracker.register(&flag).expect("slot available");
            // Simulate cancelling the worker while it is still stuck terminating.
            flag.store(true, Ordering::Relaxed);
            live_flags.push(flag);
        }
        let next = Arc::new(AtomicBool::new(false));
        let err = tracker.register(&next).unwrap_err();
        assert!(
            format!("{err:#}").contains("Too many cancelled scripts"),
            "err={err:#}"
        );
        // Once one cancelled worker finishes (drops its flag), registration succeeds again.
        live_flags.pop();
        assert!(tracker.register(&next).is_ok());
    }

    #[test]
    fn response_body_truncation_avoids_splitting_utf8_chars() {
        // Multi-byte char 'é' (0xC3 0xA9) placed right across the 8 MiB boundary.
        let mut bytes = vec![b'a'; MAX_SCRIPT_BODY_BYTES - 1];
        bytes.extend_from_slice("étail".as_bytes());
        let decoded = decode_script_body(&bytes);
        assert_eq!(decoded.len(), MAX_SCRIPT_BODY_BYTES - 1);
        assert!(!decoded.contains('\u{FFFD}'));
    }

    #[test]
    fn slow_http_exceeding_script_timeout_does_not_timeout_set_response_or_after() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                // Exceed the 50 ms script hook timeout during HTTP I/O.
                std::thread::sleep(Duration::from_millis(120));
                let mut resp =
                    String::from("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n");
                for i in 0..40 {
                    resp.push_str(&format!("X-H-{i}: value-{i}\r\n"));
                }
                let body = r#"{"ok":true}"#;
                resp.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("slow.http"),
            format!("### Slow\n# @name slow\nGET http://{addr}/slow\n"),
        )
        .unwrap();
        fs::write(
            dir.path().join("slow.http.js"),
            r#"// @timeout 50
posterman.script({
  before(req) {
    // Burn some JS jumps right before HTTP so the interrupt counter is near a check.
    let n = 0;
    for (let i = 0; i < 9500; i++) n += i;
    req.setHeader("X-N", String(n));
  },
  after(req, res) {
    test("ran after slow http", () => {
      expect(res.status).toBe(200);
      expect(res.json().ok).toBe(true);
    });
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("slow.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_by_index(0).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        server.join().unwrap();

        assert_eq!(outcome.response.unwrap().status, 200);
        let report = outcome.report.unwrap();
        assert!(!report.has_hook_error(), "hooks: {:?}", report.hooks);
        assert_eq!(report.passed_count(), 1);
    }

    #[test]
    fn secret_masking_covers_test_names_hook_errors_aborts_and_pre_send_errors() {
        let server = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(".env.local"),
            "api_secret=top-secret-9999\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("mask.http"),
            format!(
                "### Abort\n# @name abort_req\nGET {}/a\n\n### AfterErr\n# @name after_err\nGET {}/b\n",
                server.url, server.url
            ),
        )
        .unwrap();
        fs::write(
            dir.path().join("mask.http.js"),
            r#"
posterman.script({
  requests: {
    abort_req: {
      before(req) {
        vars.set("staged_token", "staged-secret-7777");
        req.abort("leak " + vars.require("api_secret") + " and " + vars.require("staged_token"));
      },
    },
    after_err: {
      after(req, res) {
        const s = vars.require("api_secret");
        test("check " + s, () => {
          expect(s).toBe("other");
        });
        expect(s).toBe("nope");
      },
    },
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("mask.http")).unwrap();

        // 1. Aborted before-hook masks both .env.local and staged secret in abort, hook error, and outcome err.
        let abort_outcome = run_outcome(
            ws.prepare_request_by_index(0).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        let err_text = format!("{:#}", abort_outcome.response.unwrap_err());
        assert!(!err_text.contains("top-secret-9999"), "{err_text}");
        assert!(!err_text.contains("staged-secret-7777"), "{err_text}");
        let abort_report = abort_outcome.report.unwrap();
        let aborted = abort_report.aborted.as_deref().unwrap_or("");
        assert!(!aborted.contains("top-secret-9999"), "{aborted}");
        assert!(!aborted.contains("staged-secret-7777"), "{aborted}");
        let formatted_abort = abort_report.format_text();
        assert!(
            !formatted_abort.contains("top-secret-9999"),
            "{formatted_abort}"
        );
        assert!(
            !formatted_abort.contains("staged-secret-7777"),
            "{formatted_abort}"
        );

        // 2. Test name, test error, and bare expect hook error all mask secrets.
        let after_outcome = run_outcome(
            ws.prepare_request_by_index(1).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(after_outcome.response.unwrap().status, 200);
        let after_report = after_outcome.report.unwrap();
        assert_eq!(after_report.tests.len(), 1);
        assert!(
            !after_report.tests[0].name.contains("top-secret-9999"),
            "{}",
            after_report.tests[0].name
        );
        let formatted_after = after_report.format_text();
        assert!(
            !formatted_after.contains("top-secret-9999"),
            "{formatted_after}"
        );
        assert!(formatted_after.contains("***"), "{formatted_after}");
    }

    #[test]
    fn script_vars_unset_falls_back_to_env_value_within_same_send() {
        let server = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "token=from-env\n").unwrap();
        fs::write(
            dir.path().join("unset.http"),
            format!(
                "@wrapped = W:{{{{token}}}}\n### Run\n# @name run\nGET {}/u\n",
                server.url
            ),
        )
        .unwrap();
        fs::write(
            dir.path().join("unset.http.js"),
            r#"
posterman.script({
  before(req) {
    const beforeUnset = vars.get("token");
    vars.unset("token");
    const afterUnset = vars.get("token");
    const wrapped = vars.get("wrapped");
    req.setHeader("X-Before", String(beforeUnset));
    req.setHeader("X-After", String(afterUnset));
    req.setHeader("X-Wrapped", String(wrapped));
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        let root = ws.root().unwrap().to_path_buf();
        ws.apply_script_overlay(
            &root,
            Some(Path::new("env/dev.env")),
            &[OverlayOp::Set {
                name: "token".into(),
                value: "from-script".into(),
            }],
        )
        .unwrap();
        ws.select(Path::new("unset.http")).unwrap();

        let outcome = run_outcome(
            ws.prepare_request_by_index(0).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(outcome.response.unwrap().status, 200);
        let received = server.received();
        assert_eq!(received.header("x-before"), Some("from-script"));
        assert_eq!(received.header("x-after"), Some("from-env"));
        assert_eq!(received.header("x-wrapped"), Some("W:from-env"));
    }
}
