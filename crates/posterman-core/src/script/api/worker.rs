use super::super::{
    HookExecution, HookPhase, HookReport, MAX_SCRIPT_BODY_BYTES, ScriptError, ScriptErrorKind,
    ScriptExecutionContext, ScriptOutcome, ScriptPlan,
    js::{self, InterruptController},
};
use super::{
    bindings::{install_host_and_prelude, map_js},
    host::HostState,
};
use crate::{env, fs_safe, http, parser, response_ref::ResponseCache, workspace::PreparedRequest};
use anyhow::{Context as _, Result, anyhow, bail};
use rquickjs::{Ctx, Function, Object};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Instant,
};

const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_DETACHED_CANCELLED_WORKERS: usize = 4;

/// Tracks live scripted workers via worker-owned liveness tokens paired with their `cancel` flags
/// so we can count how many cancelled workers are still terminating without being fooled by callers
/// retaining their `cancel` handle after a worker exits.
pub(super) struct DetachedWorkerTracker {
    live: Mutex<Vec<(Weak<()>, Arc<AtomicBool>)>>,
    max_detached: usize,
}

impl DetachedWorkerTracker {
    pub(super) const fn new(max_detached: usize) -> Self {
        Self {
            live: Mutex::new(Vec::new()),
            max_detached,
        }
    }

    pub(super) fn register(&self, cancel: &Arc<AtomicBool>) -> Result<Arc<()>> {
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut detached_cancelled = 0usize;
        live.retain(|(liveness, flag)| {
            if liveness.upgrade().is_some() {
                if flag.load(Ordering::Relaxed) {
                    detached_cancelled += 1;
                }
                true
            } else {
                false
            }
        });
        if detached_cancelled >= self.max_detached {
            bail!("Too many cancelled scripts are still terminating; wait a moment and try again");
        }
        let liveness = Arc::new(());
        live.push((Arc::downgrade(&liveness), Arc::clone(cancel)));
        Ok(liveness)
    }
}

static DETACHED_WORKERS: DetachedWorkerTracker =
    DetachedWorkerTracker::new(MAX_DETACHED_CANCELLED_WORKERS);

/// Spawn the scripted request worker thread (`posterman-script`, 8 MiB stack) and invoke
/// `on_done` once the [`ScriptOutcome`] has been sent over the channel.
pub(crate) fn spawn_scripted(
    prepared: PreparedRequest,
    cancel: Arc<AtomicBool>,
    on_done: impl FnOnce() + Send + 'static,
) -> Result<mpsc::Receiver<ScriptOutcome>> {
    // Keep a dedicated worker-owned liveness token so the tracker reflects actual thread
    // lifetime even if the caller retains its `cancel` handle after the worker exits.
    let liveness = DETACHED_WORKERS.register(&cancel)?;
    let (sender, receiver) = mpsc::channel();
    std::thread::Builder::new()
        .name("posterman-script".into())
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || {
            let _liveness = liveness;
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
        let response = http::execute_prepared(
            &prepared.request,
            &prepared.prepared_body,
            &prepared.workspace_root,
            &prepared.file_path,
            http::REQUEST_TIMEOUT,
            &cancel,
        );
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
        prepared.prepared_body,
        prepared.name,
        prepared.request_id,
        prepared.workspace_root,
        prepared.file_path,
        plan,
        exec_ctx,
        cancel,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectPayload {
    registered: bool,
    has_before_each: bool,
    has_after_each: bool,
    has_on_error: bool,
    has_request_before: bool,
    has_request_after: bool,
    has_request_error: bool,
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
    #[serde(default)]
    body_overridden: bool,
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
    prepared_body: crate::body::PreparedBody,
    request_name: String,
    request_id: Option<String>,
    workspace_root: PathBuf,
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
                let err = state.record_hook_error(
                    HookPhase::Load,
                    std::time::Duration::ZERO,
                    err,
                    false,
                    false,
                );
                return state.take_outcome(
                    Err(anyhow!("{err}")),
                    false,
                    effective_method,
                    effective_url,
                );
            }
        };

        // 1. Evaluate sidecar source to register top-level hooks.
        interrupt.reset_deadline(plan.limits.timeout);
        let load_started = Instant::now();
        if let Err(err) =
            js::eval_with_filename::<()>(&ctx, &plan.source, &script_filename, &interrupt)
        {
            let mut state = host_state.borrow_mut();
            let err =
                state.record_hook_error(HookPhase::Load, load_started.elapsed(), err, false, false);
            return state.take_outcome(
                Err(anyhow!("{err}")),
                false,
                effective_method,
                effective_url,
            );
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
                let err = state.record_hook_error(
                    HookPhase::Load,
                    std::time::Duration::ZERO,
                    err,
                    false,
                    false,
                );
                return state.take_outcome(
                    Err(anyhow!("{err}")),
                    false,
                    effective_method,
                    effective_url,
                );
            }
        };

        if !inspect.registered {
            host_state
                .borrow_mut()
                .report
                .warnings
                .push("Sidecar script evaluated cleanly without registering any hooks".into());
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
            body_overridden: false,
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
            let err = state.record_hook_error(
                HookPhase::Load,
                std::time::Duration::ZERO,
                err,
                false,
                false,
            );
            return state.take_outcome(
                Err(anyhow!("{err}")),
                false,
                effective_method,
                effective_url,
            );
        }

        // 4. Run `beforeEach`, then request `before`.
        let before_steps = [
            (inspect.has_before_each, HookPhase::BeforeEach, "file"),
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
                let err = state.record_hook_error(
                    phase,
                    std::time::Duration::ZERO,
                    ScriptError::new(ScriptErrorKind::Cancelled, "Script execution was cancelled"),
                    false,
                    false,
                );
                return state.take_outcome(
                    Err(anyhow!("{err}")),
                    true,
                    effective_method,
                    effective_url,
                );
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
                    let err = state.record_hook_error(phase, elapsed, err, true, true);
                    return state.take_outcome(
                        Err(anyhow!("{err}")),
                        true,
                        effective_method,
                        effective_url,
                    );
                }
            }
        }

        if cancel.load(Ordering::Relaxed) {
            return host_state.borrow_mut().take_outcome(
                Err(anyhow!("Request cancelled")),
                true,
                effective_method,
                effective_url,
            );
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
                let err = state.record_hook_error(
                    HookPhase::RequestBefore,
                    std::time::Duration::ZERO,
                    err,
                    false,
                    false,
                );
                return state.take_outcome(
                    Err(anyhow!("{err}")),
                    true,
                    effective_method,
                    effective_url,
                );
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

        let effective_body = if final_payload.body_overridden {
            crate::body::PreparedBody::Inline
        } else {
            prepared_body
        };

        let http_result = http::execute_prepared(
            &final_request,
            &effective_body,
            &workspace_root,
            &file_path,
            http::REQUEST_TIMEOUT,
            &cancel,
        );

        // 6. If cancelled during HTTP, skip post-send hooks and exit cleanly.
        if cancel.load(Ordering::Relaxed) {
            return host_state.borrow_mut().take_outcome(
                http_result,
                true,
                effective_method,
                effective_url,
            );
        }

        // 7. Install response metadata or transport error and run `after` / `onError` hooks.
        let (bridge_method, post_steps) = match &http_result {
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
                let res_meta_json = serde_json::to_string(&meta).expect("serialize res meta");

                interrupt.reset_deadline(plan.limits.timeout);
                if let Err(err) = call_bridge_void(
                    &ctx,
                    &bridge,
                    "setResponse",
                    (res_meta_json,),
                    &script_filename,
                    &interrupt,
                ) {
                    let mut state = host_state.borrow_mut();
                    let _ = state.record_hook_error(
                        HookPhase::RequestAfter,
                        std::time::Duration::ZERO,
                        err,
                        false,
                        false,
                    );
                    return state.take_outcome(http_result, true, effective_method, effective_url);
                }

                (
                    "runAfter",
                    [
                        (
                            inspect.has_request_after,
                            HookPhase::RequestAfter,
                            "request",
                        ),
                        (inspect.has_after_each, HookPhase::AfterEach, "file"),
                    ],
                )
            }
            Err(error) => {
                host_state.borrow_mut().response_body = None;
                let msg = format!("{error:#}");
                let error_json = serde_json::to_string(&msg).expect("serialize error");

                interrupt.reset_deadline(plan.limits.timeout);
                if let Err(err) = call_bridge_void(
                    &ctx,
                    &bridge,
                    "setError",
                    (error_json,),
                    &script_filename,
                    &interrupt,
                ) {
                    let mut state = host_state.borrow_mut();
                    let _ = state.record_hook_error(
                        HookPhase::RequestError,
                        std::time::Duration::ZERO,
                        err,
                        false,
                        false,
                    );
                    return state.take_outcome(http_result, true, effective_method, effective_url);
                }

                (
                    "runError",
                    [
                        (
                            inspect.has_request_error,
                            HookPhase::RequestError,
                            "request",
                        ),
                        (inspect.has_on_error, HookPhase::OnError, "file"),
                    ],
                )
            }
        };

        for (enabled, phase, scope) in post_steps {
            if !enabled || cancel.load(Ordering::Relaxed) {
                continue;
            }
            interrupt.reset_deadline(plan.limits.timeout);
            host_state.borrow_mut().begin_hook();
            let started = Instant::now();
            let hook_result = call_bridge_void(
                &ctx,
                &bridge,
                bridge_method,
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
                    // Post-send hook errors are recorded in `HookReport` without hiding `http_result`.
                    let mut state = host_state.borrow_mut();
                    let _ = state.record_hook_error(phase, elapsed, err, true, false);
                }
            }
        }

        host_state
            .borrow_mut()
            .take_outcome(http_result, true, effective_method, effective_url)
    })
}

fn call_bridge_void<'js, A: rquickjs::function::IntoArgs<'js>>(
    ctx: &Ctx<'js>,
    bridge: &Object<'js>,
    method: &str,
    args: A,
    filename: &str,
    interrupt: &InterruptController,
) -> std::result::Result<(), ScriptError> {
    let func: Function<'js> = map_js(bridge.get(method), ctx, Some(filename), interrupt)?;
    map_js(func.call::<_, ()>(args), ctx, Some(filename), interrupt)
}

fn call_bridge_json<'js, A: rquickjs::function::IntoArgs<'js>, T: serde::de::DeserializeOwned>(
    ctx: &Ctx<'js>,
    bridge: &Object<'js>,
    method: &str,
    args: A,
    filename: &str,
    interrupt: &InterruptController,
) -> std::result::Result<T, ScriptError> {
    let func: Function<'js> = map_js(bridge.get(method), ctx, Some(filename), interrupt)?;
    let raw: String = map_js(func.call(args), ctx, Some(filename), interrupt)?;
    serde_json::from_str(&raw).map_err(|err| {
        ScriptError::new(
            ScriptErrorKind::Runtime,
            format!("Invalid bridge JSON from {method}: {err}"),
        )
    })
}

pub(super) fn decode_script_body(bytes: &[u8]) -> String {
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
