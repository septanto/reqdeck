//! Bounded QuickJS runtime setup, interrupt/deadline handling, and error mapping.

use super::{ScriptError, ScriptErrorKind, ScriptLimits, ScriptLocation};
use anyhow::{Context as _, Result};
use rquickjs::{
    CatchResultExt, CaughtError, Context, Ctx, Error as JsError, FromJs, Runtime,
    context::EvalOptions,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// Shared deadline and cancellation controller wired into QuickJS's interrupt handler
/// and checked at the entry of Rust host callbacks.
#[derive(Clone)]
pub struct InterruptController {
    inner: Arc<InterruptInner>,
}

struct InterruptInner {
    epoch: Instant,
    deadline_ns: AtomicU64,
    timeout_ms: AtomicU64,
    cancel: Arc<AtomicBool>,
    timed_out: AtomicBool,
    cancelled: AtomicBool,
}

impl InterruptController {
    pub fn new(timeout: Duration, cancel: Arc<AtomicBool>) -> Self {
        let epoch = Instant::now();
        let timeout_ms = timeout.as_millis().min(u64::MAX as u128) as u64;
        let deadline_ns = timeout.as_nanos().min(u64::MAX as u128) as u64;
        Self {
            inner: Arc::new(InterruptInner {
                epoch,
                deadline_ns: AtomicU64::new(deadline_ns),
                timeout_ms: AtomicU64::new(timeout_ms),
                cancel,
                timed_out: AtomicBool::new(false),
                cancelled: AtomicBool::new(false),
            }),
        }
    }

    /// Reset the deadline budget relative to now (called before each hook).
    pub fn reset_deadline(&self, timeout: Duration) {
        let elapsed_ns = self.inner.epoch.elapsed().as_nanos();
        let next_ns = elapsed_ns
            .saturating_add(timeout.as_nanos())
            .min(u64::MAX as u128) as u64;
        let timeout_ms = timeout.as_millis().min(u64::MAX as u128) as u64;
        self.inner.timed_out.store(false, Ordering::Relaxed);
        self.inner.timeout_ms.store(timeout_ms, Ordering::Relaxed);
        self.inner.deadline_ns.store(next_ns, Ordering::Release);
    }

    /// Returns `true` when execution must stop due to cancellation or deadline expiry.
    pub fn should_interrupt(&self) -> bool {
        if self.inner.cancel.load(Ordering::Relaxed) {
            self.inner.cancelled.store(true, Ordering::Relaxed);
            return true;
        }
        let elapsed_ns = self.inner.epoch.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        if elapsed_ns >= self.inner.deadline_ns.load(Ordering::Acquire) {
            self.inner.timed_out.store(true, Ordering::Relaxed);
            return true;
        }
        false
    }

    pub fn was_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::Relaxed) || self.inner.cancel.load(Ordering::Relaxed)
    }

    pub fn was_timed_out(&self) -> bool {
        self.inner.timed_out.load(Ordering::Relaxed)
    }

    pub fn timeout_ms(&self) -> u64 {
        self.inner.timeout_ms.load(Ordering::Relaxed)
    }
}

/// Create a bounded QuickJS `Runtime` + `Context` with memory cap, stack cap, and
/// deadline/cancellation interrupt handler installed.
pub fn runtime(
    limits: ScriptLimits,
    cancel: Arc<AtomicBool>,
) -> Result<(Runtime, Context, InterruptController)> {
    let runtime = Runtime::new().context("Could not initialize JavaScript runtime")?;
    runtime.set_memory_limit(limits.memory_bytes);
    runtime.set_max_stack_size(limits.stack_bytes);
    let interrupt = InterruptController::new(limits.timeout, cancel);
    let handler_controller = interrupt.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || {
        handler_controller.should_interrupt()
    })));
    let context = Context::full(&runtime).context("Could not initialize JavaScript context")?;
    Ok((runtime, context, interrupt))
}

/// Evaluate `source` in `ctx` using `filename` (workspace-relative POSIX path) for
/// stack traces and error locations.
pub fn eval_with_filename<'js, V: FromJs<'js>>(
    ctx: &Ctx<'js>,
    source: &str,
    filename: &str,
    interrupt: &InterruptController,
) -> std::result::Result<V, ScriptError> {
    let mut options = EvalOptions::default();
    options.global = true;
    options.strict = true;
    options.filename = Some(filename.to_owned());
    let value = ctx
        .eval_with_options(source, options)
        .catch(ctx)
        .map_err(|caught| map_caught_error(caught, Some(filename), interrupt))?;
    fail_if_interrupted(interrupt)?;
    Ok(value)
}

/// Host-callback interrupts surface as catchable JS exceptions, so a script can swallow
/// them and return normally. Treat any latched timeout/cancellation as a failure even when
/// evaluation itself returned `Ok`.
pub fn fail_if_interrupted(
    interrupt: &InterruptController,
) -> std::result::Result<(), ScriptError> {
    if interrupt.was_cancelled() {
        return Err(ScriptError::new(
            ScriptErrorKind::Cancelled,
            "Script execution was cancelled",
        ));
    }
    if interrupt.was_timed_out() {
        return Err(ScriptError::new(
            ScriptErrorKind::Timeout,
            format!(
                "Script hook ran past its {} ms time limit",
                interrupt.timeout_ms()
            ),
        ));
    }
    Ok(())
}

/// Convert a QuickJS `CaughtError` into a structured [`ScriptError`] with workspace-relative
/// `file:line` location when available.
pub fn map_caught_error(
    caught: CaughtError<'_>,
    preferred_file: Option<&str>,
    interrupt: &InterruptController,
) -> ScriptError {
    // Check interrupt state first: an interrupt raises an uncatchable InternalError
    // whose message alone does not distinguish cancellation from timeout.
    let location = extract_location(&caught, preferred_file);
    if interrupt.was_cancelled() {
        return ScriptError::new(ScriptErrorKind::Cancelled, "Script execution was cancelled")
            .with_location(location);
    }
    if interrupt.was_timed_out() {
        return ScriptError::new(
            ScriptErrorKind::Timeout,
            format!(
                "Script hook ran past its {} ms time limit",
                interrupt.timeout_ms()
            ),
        )
        .with_location(location);
    }

    match caught {
        CaughtError::Exception(ex) => {
            let name = ex
                .as_object()
                .get::<_, Option<String>>("name")
                .ok()
                .flatten()
                .unwrap_or_default();
            let raw_message = ex.message().unwrap_or_default();
            let lower_msg = raw_message.to_ascii_lowercase();

            if name == "InternalError" && lower_msg.contains("out of memory") {
                return ScriptError::new(
                    ScriptErrorKind::OutOfMemory,
                    "Script exceeded its memory limit",
                )
                .with_location(location);
            }
            if (name == "InternalError" && lower_msg.contains("stack overflow"))
                || (name == "RangeError" && lower_msg.contains("maximum call stack size exceeded"))
            {
                return ScriptError::new(
                    ScriptErrorKind::StackOverflow,
                    "Script exceeded the maximum call stack size",
                )
                .with_location(location);
            }
            if name == "InternalError" && lower_msg == "interrupted" {
                return ScriptError::new(
                    ScriptErrorKind::Timeout,
                    format!(
                        "Script hook ran past its {} ms time limit",
                        interrupt.timeout_ms()
                    ),
                )
                .with_location(location);
            }
            if name == "PostermanAbortError" {
                let msg = if raw_message.is_empty() {
                    "Request aborted by script".to_owned()
                } else {
                    raw_message
                };
                return ScriptError::new(ScriptErrorKind::Aborted, msg).with_location(location);
            }
            if name == "AssertionError" {
                let msg = if raw_message.is_empty() {
                    "Assertion failed".to_owned()
                } else {
                    raw_message
                };
                return ScriptError::new(ScriptErrorKind::Assertion, msg).with_location(location);
            }
            if name == "SyntaxError" {
                let msg = if raw_message.is_empty() {
                    "Syntax error in script".to_owned()
                } else {
                    format!("SyntaxError: {raw_message}")
                };
                return ScriptError::new(ScriptErrorKind::Syntax, msg).with_location(location);
            }

            let msg = match (name.is_empty(), raw_message.is_empty()) {
                (false, false) => format!("{name}: {raw_message}"),
                (false, true) => name,
                (true, false) => raw_message,
                (true, true) => "Script threw an error".to_owned(),
            };
            ScriptError::new(ScriptErrorKind::Runtime, msg).with_location(location)
        }
        CaughtError::Value(val) => {
            if val.is_null() {
                return ScriptError::new(ScriptErrorKind::Runtime, "null").with_location(location);
            }
            if val.is_undefined() {
                return ScriptError::new(ScriptErrorKind::Runtime, "undefined")
                    .with_location(location);
            }
            let text = val
                .as_string()
                .and_then(|s| s.to_string().ok())
                .unwrap_or_else(|| format!("{val:?}"));
            ScriptError::new(ScriptErrorKind::Runtime, text).with_location(location)
        }
        CaughtError::Error(err) => {
            if matches!(err, JsError::Allocation) {
                return ScriptError::new(
                    ScriptErrorKind::OutOfMemory,
                    "Script exceeded its memory limit",
                );
            }
            let text = err.to_string();
            let lower = text.to_ascii_lowercase();
            if lower.contains("out of memory") {
                ScriptError::new(
                    ScriptErrorKind::OutOfMemory,
                    "Script exceeded its memory limit",
                )
            } else if lower.contains("stack overflow") {
                ScriptError::new(
                    ScriptErrorKind::StackOverflow,
                    "Script exceeded the maximum call stack size",
                )
            } else {
                ScriptError::new(ScriptErrorKind::Runtime, text)
            }
        }
    }
}

fn extract_location(
    caught: &CaughtError<'_>,
    preferred_file: Option<&str>,
) -> Option<ScriptLocation> {
    let CaughtError::Exception(ex) = caught else {
        return None;
    };
    if let Some(stack) = ex.stack()
        && let Some(loc) = parse_stack_location(&stack, preferred_file)
    {
        return Some(loc);
    }
    let file = ex
        .as_object()
        .get::<_, Option<String>>("fileName")
        .ok()
        .flatten()
        .filter(|s| !s.is_empty());
    let line = ex
        .as_object()
        .get::<_, Option<i32>>("lineNumber")
        .ok()
        .flatten()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| n > 0);
    match (file, line) {
        (Some(file), Some(line)) => Some(ScriptLocation { file, line }),
        _ => None,
    }
}

/// Parse QuickJS stack frames such as `    at fn (api/users.http.js:12:5)` or
/// `    at api/users.http.js:3:1`, preferring frames belonging to `preferred_file`.
pub(crate) fn parse_stack_location(
    stack: &str,
    preferred_file: Option<&str>,
) -> Option<ScriptLocation> {
    let mut fallback: Option<ScriptLocation> = None;
    for raw_line in stack.lines() {
        let trimmed = raw_line.trim();
        let Some(rest) = trimmed.strip_prefix("at ") else {
            continue;
        };
        let target = if let Some(stripped) = rest.strip_suffix(')')
            && let Some((_, inside)) = stripped.split_once(" (")
        {
            inside
        } else {
            rest
        };
        if let Some(loc) = parse_file_line_spec(target) {
            if preferred_file.is_some_and(|pref| loc.file == pref) {
                return Some(loc);
            }
            if fallback.is_none() && !loc.file.starts_with('<') {
                fallback = Some(loc);
            }
        }
    }
    fallback
}

/// Parse `<file>:<line>` or `<file>:<line>:<col>` from the right so paths with colons work.
fn parse_file_line_spec(spec: &str) -> Option<ScriptLocation> {
    let (head, last) = spec.rsplit_once(':')?;
    let last_num: usize = last.parse().ok()?;
    if let Some((file, mid)) = head.rsplit_once(':')
        && let Ok(line) = mid.parse::<usize>()
        && !file.is_empty()
        && line > 0
    {
        return Some(ScriptLocation {
            file: file.to_owned(),
            line,
        });
    }
    if !head.is_empty() && last_num > 0 {
        return Some(ScriptLocation {
            file: head.to_owned(),
            line: last_num,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn run_script<V>(
        source: &str,
        filename: &str,
        limits: ScriptLimits,
        cancel: Arc<AtomicBool>,
    ) -> std::result::Result<V, ScriptError>
    where
        V: for<'js> FromJs<'js>,
    {
        let (_rt, ctx, interrupt) = runtime(limits, cancel).expect("runtime");
        ctx.with(|ctx| eval_with_filename(&ctx, source, filename, &interrupt))
    }

    #[test]
    fn infinite_loop_stops_near_deadline_and_try_catch_cannot_swallow_it() {
        let limits = ScriptLimits {
            timeout: Duration::from_millis(80),
            ..ScriptLimits::default()
        };
        let started = Instant::now();
        let err = run_script::<()>(
            "try { while (true) {} } catch (e) { 'swallowed'; }",
            "api/loop.http.js",
            limits,
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap_err();
        let elapsed = started.elapsed();
        assert_eq!(err.kind, ScriptErrorKind::Timeout, "err={err:?}");
        assert!(
            elapsed < Duration::from_millis(130),
            "expected stop within 50 ms of 80 ms deadline, took {elapsed:?}"
        );
        assert!(err.message.contains("ran past its"), "msg={}", err.message);
        let loc = err.location.expect("timeout should carry location");
        assert_eq!(loc.file, "api/loop.http.js");
        assert_eq!(loc.line, 1);
    }

    #[test]
    fn cancel_flag_interrupts_loop_before_deadline() {
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        let trigger = thread::spawn(move || {
            thread::sleep(Duration::from_millis(40));
            cancel_bg.store(true, Ordering::Relaxed);
        });
        let limits = ScriptLimits {
            timeout: Duration::from_secs(2),
            ..ScriptLimits::default()
        };
        let started = Instant::now();
        let err =
            run_script::<()>("while (true) {}", "api/cancel.http.js", limits, cancel).unwrap_err();
        trigger.join().unwrap();
        assert_eq!(err.kind, ScriptErrorKind::Cancelled, "err={err:?}");
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "expected prompt cancellation, took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn huge_allocation_raises_out_of_memory_and_process_survives() {
        let err = run_script::<()>(
            "new Array(1e9).fill(1);",
            "api/oom.http.js",
            ScriptLimits::default(),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap_err();
        assert_eq!(err.kind, ScriptErrorKind::OutOfMemory, "err={err:?}");
    }

    #[test]
    fn deep_recursion_raises_stack_overflow() {
        let err = run_script::<()>(
            "function f(n) { return f(n + 1); }\nf(0);",
            "api/stack.http.js",
            ScriptLimits::default(),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap_err();
        assert_eq!(err.kind, ScriptErrorKind::StackOverflow, "err={err:?}");
        let loc = err.location.expect("stack overflow should carry location");
        assert_eq!(loc.file, "api/stack.http.js");
        assert_eq!(loc.line, 1);
    }

    #[test]
    fn pathological_regex_stops_at_deadline() {
        let limits = ScriptLimits {
            timeout: Duration::from_millis(100),
            ..ScriptLimits::default()
        };
        let started = Instant::now();
        let err = run_script::<bool>(
            r#"/(a+)+$/.test("a".repeat(40) + "b");"#,
            "api/regex.http.js",
            limits,
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap_err();
        assert_eq!(err.kind, ScriptErrorKind::Timeout, "err={err:?}");
        assert!(
            started.elapsed() < Duration::from_millis(400),
            "expected regex timeout, took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn host_globals_are_undefined_in_bare_runtime() {
        let types: String = run_script(
            r#"[typeof process, typeof require, typeof fetch, typeof os, typeof std].join(",")"#,
            "api/globals.http.js",
            ScriptLimits::default(),
            Arc::new(AtomicBool::new(false)),
        )
        .expect("eval globals check");
        assert_eq!(types, "undefined,undefined,undefined,undefined,undefined");
    }

    #[test]
    fn syntax_and_runtime_errors_report_workspace_relative_file_and_line() {
        let syntax = run_script::<()>(
            "const a = 1;\nconst b = ;\n",
            "api/users.http.js",
            ScriptLimits::default(),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap_err();
        assert_eq!(syntax.kind, ScriptErrorKind::Syntax, "err={syntax:?}");
        assert_eq!(
            syntax.location,
            Some(ScriptLocation {
                file: "api/users.http.js".into(),
                line: 2,
            })
        );

        let runtime_err = run_script::<()>(
            "function boom() {\n  throw new TypeError('bad arg');\n}\nboom();\n",
            "api/users.http.js",
            ScriptLimits::default(),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap_err();
        assert_eq!(runtime_err.kind, ScriptErrorKind::Runtime);
        assert!(runtime_err.message.contains("bad arg"));
        assert_eq!(
            runtime_err.location,
            Some(ScriptLocation {
                file: "api/users.http.js".into(),
                line: 2,
            })
        );
    }

    /// Documents the known QuickJS interrupt granularity limitation: the interrupt handler
    /// is checked every 10,000 interpreter jumps, so a loop calling an expensive native
    /// builtin (`JSON.parse` on a 400 KB document) delays the first check to ~5,000
    /// iterations (~90 s). Kept `#[ignore]` so `cargo test` stays fast while the
    /// limitation remains explicitly recorded.
    #[test]
    #[ignore]
    fn slow_native_body_loop_exceeds_deadline_due_to_jump_granularity() {
        let limits = ScriptLimits {
            timeout: Duration::from_millis(200),
            ..ScriptLimits::default()
        };
        let started = Instant::now();
        let err = run_script::<()>(
            r#"
            const big = JSON.stringify({ items: Array.from({ length: 8000 }, (_, i) => ({ i, v: "xxxxxxxxxxxxxxxxxxxx" })) });
            while (true) { JSON.parse(big); }
            "#,
            "api/slow.http.js",
            limits,
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap_err();
        assert_eq!(err.kind, ScriptErrorKind::Timeout);
        assert!(started.elapsed() > limits.timeout);
    }
}
