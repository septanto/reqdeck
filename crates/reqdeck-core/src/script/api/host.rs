use super::super::{
    HookExecution, HookPhase, HookReport, LogEntry, LogLevel, MAX_LOG_BYTES, MAX_LOG_ENTRIES,
    MAX_TEST_BYTES, MAX_TEST_ENTRIES, MAX_WARNING_BYTES, MAX_WARNING_ENTRIES, OverlayOp,
    ScriptError, ScriptErrorKind, ScriptExecutionContext, ScriptOutcome, ScriptPlan, ScriptVars,
    TestResult, js, source_fingerprint,
};
use crate::{env, http, response_ref::ResponseCache};
use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use std::{collections::BTreeSet, path::PathBuf};

pub(super) struct HostState {
    script_filename: String,
    file_path: PathBuf,
    variables: env::Variables,
    cached_responses: ResponseCache,
    accessed_process_vars: BTreeSet<String>,
    working_overlay: ScriptVars,
    staged_overlay: Option<ScriptVars>,
    staged_ops: Vec<OverlayOp>,
    committed_ops: Vec<OverlayOp>,
    secret_mask_cache: Vec<String>,
    observed_secrets: BTreeSet<String>,
    pub(super) report: HookReport,
    current_phase: HookPhase,
    log_bytes: usize,
    test_bytes: usize,
    warning_bytes: usize,
    pub(super) response_body: Option<Vec<u8>>,
}

impl HostState {
    pub(super) fn new(
        script_filename: String,
        file_path: PathBuf,
        plan: &ScriptPlan,
        ctx: ScriptExecutionContext,
        known_secrets: env::SecretMask,
    ) -> Self {
        let mut working_overlay = ScriptVars::default();
        for (name, value) in ctx.variables.script_overlay() {
            let _ = working_overlay.set(name.clone(), value.clone());
        }
        let mut state = Self {
            script_filename,
            file_path,
            variables: ctx.variables,
            cached_responses: ctx.cached_responses,
            accessed_process_vars: ctx.accessed_process_vars,
            working_overlay,
            staged_overlay: None,
            staged_ops: Vec::new(),
            committed_ops: Vec::new(),
            secret_mask_cache: Vec::new(),
            observed_secrets: known_secrets.into_values().into_iter().collect(),
            report: HookReport {
                script_path: Some(plan.path.clone()),
                source_fingerprint: Some(source_fingerprint(&plan.source)),
                ..HookReport::default()
            },
            current_phase: HookPhase::Load,
            log_bytes: 0,
            test_bytes: 0,
            warning_bytes: 0,
            response_body: None,
        };
        state.refresh_secret_mask();
        state
    }

    pub(super) fn active_overlay(&self) -> &ScriptVars {
        self.staged_overlay
            .as_ref()
            .unwrap_or(&self.working_overlay)
    }

    pub(super) fn refresh_secret_mask(&mut self) {
        let current = self.variables.secret_mask_values(
            &self.accessed_process_vars,
            self.active_overlay().as_values_ref(),
        );
        // Secrets stay masked for the whole send, even after `vars.set` overwrites/unsets them
        // or a hook rolls back, because a JS closure may still hold the plaintext.
        self.observed_secrets
            .extend(current.into_iter().filter(|value| !value.is_empty()));
        let mut mask: Vec<String> = self.observed_secrets.iter().cloned().collect();
        // Longest first so a secret that contains another is fully masked.
        mask.sort_by_key(|value| std::cmp::Reverse(value.len()));
        self.secret_mask_cache = mask;
    }

    pub(super) fn begin_hook(&mut self, phase: HookPhase) {
        self.current_phase = phase;
        self.staged_overlay = Some(self.working_overlay.clone());
        self.staged_ops.clear();
    }

    pub(super) fn commit_hook(&mut self) {
        if let Some(staged) = self.staged_overlay.take() {
            self.working_overlay = staged;
        }
        self.commit_staged_ops();
    }

    /// Promote staged `vars.set` / `vars.unset` calls into the committed overlay.
    /// Used both for successful hooks and for writes made while the sidecar is evaluated
    /// (outside a per-hook transaction) after the file has loaded cleanly.
    pub(super) fn commit_staged_ops(&mut self) {
        let ops = std::mem::take(&mut self.staged_ops);
        self.committed_ops.extend(ops);
        self.refresh_secret_mask();
    }

    pub(super) fn rollback_hook(&mut self) {
        self.staged_overlay = None;
        self.staged_ops.clear();
        self.refresh_secret_mask();
    }

    pub(super) fn mask(&self, text: &str) -> String {
        env::mask_secrets(text, &self.secret_mask_cache)
    }

    pub(super) fn mask_error(&self, mut err: ScriptError) -> ScriptError {
        err.message = self.mask(&err.message);
        err
    }

    /// Record a warning, masking secrets and enforcing entry/byte caps.
    pub(super) fn push_warning(&mut self, raw_message: String) {
        let secrets = &self.secret_mask_cache;
        push_capped(
            &mut self.report.warnings,
            &mut self.warning_bytes,
            &mut self.report.warnings_truncated,
            MAX_WARNING_ENTRIES,
            MAX_WARNING_BYTES,
            || {
                let masked = env::mask_secrets(&raw_message, secrets);
                (masked.len(), masked)
            },
        );
    }

    pub(super) fn push_log(&mut self, level: LogLevel, raw_message: &str) {
        let secrets = &self.secret_mask_cache;
        push_capped(
            &mut self.report.logs,
            &mut self.log_bytes,
            &mut self.report.logs_truncated,
            MAX_LOG_ENTRIES,
            MAX_LOG_BYTES,
            || {
                let masked = env::mask_secrets(raw_message, secrets);
                (
                    masked.len(),
                    LogEntry {
                        level,
                        message: masked,
                    },
                )
            },
        );
    }

    pub(super) fn var_get(&mut self, name: &str) -> Result<Option<String>> {
        if !env::is_valid_name(name) {
            bail!("Invalid variable name: {name}");
        }
        self.expand_from_variables(name)
    }

    pub(super) fn expand_from_variables(&mut self, name: &str) -> Result<Option<String>> {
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

    pub(super) fn var_set(&mut self, name: String, value: String) -> Result<()> {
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

    pub(super) fn var_unset(&mut self, name: String) -> Result<()> {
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

    pub(super) fn var_env(&mut self, name: &str) -> Result<Option<String>> {
        if !env::is_valid_name(name) {
            bail!("Invalid process environment variable name: {name}");
        }
        let Some(value) = self.variables.get_process_env(name).map(str::to_owned) else {
            return Ok(None);
        };
        if self.accessed_process_vars.insert(name.to_owned()) {
            self.refresh_secret_mask();
        }
        Ok(Some(value))
    }

    pub(super) fn record_test(&mut self, raw_json: &str) -> Result<()> {
        #[derive(Deserialize)]
        struct RawTest {
            name: String,
            passed: bool,
            error: Option<String>,
            stack: Option<String>,
        }
        let parsed: RawTest =
            serde_json::from_str(raw_json).context("Invalid test result payload")?;
        let secrets = &self.secret_mask_cache;
        let filename = &self.script_filename;
        let phase = self.current_phase;
        let passed = parsed.passed;
        let recorded = self.report.tests.len();
        push_capped(
            &mut self.report.tests,
            &mut self.test_bytes,
            &mut self.report.tests_truncated,
            MAX_TEST_ENTRIES,
            MAX_TEST_BYTES,
            || {
                let location = parsed
                    .stack
                    .as_deref()
                    .and_then(|stack| js::parse_stack_location(stack, Some(filename)));
                let name = env::mask_secrets(&parsed.name, secrets);
                let error = parsed.error.map(|msg| env::mask_secrets(&msg, secrets));
                let size = name.len() + error.as_ref().map_or(0, String::len);
                (
                    size,
                    TestResult {
                        name,
                        passed: parsed.passed,
                        error,
                        location,
                        phase,
                    },
                )
            },
        );
        if self.report.tests.len() == recorded {
            if passed {
                self.report.dropped_passed_tests += 1;
            } else {
                self.report.dropped_failed_tests += 1;
            }
        }
        Ok(())
    }

    /// Mask a hook error (before any rollback so staged secrets are masked too), optionally
    /// roll back the current hook transaction and record `aborted`, and append the failed
    /// [`HookExecution`] to the report. Returns the masked error.
    pub(super) fn record_hook_error(
        &mut self,
        phase: HookPhase,
        elapsed: std::time::Duration,
        err: ScriptError,
        rollback: bool,
        record_abort: bool,
    ) -> ScriptError {
        let err = self.mask_error(err);
        if rollback {
            self.rollback_hook();
        }
        if record_abort && err.kind == ScriptErrorKind::Aborted {
            self.report.aborted = Some(err.message.clone());
        }
        self.report.hooks.push(HookExecution {
            phase,
            elapsed,
            error: Some(err.clone()),
        });
        err
    }

    /// Take the accumulated report (and optionally committed overlay) into a [`ScriptOutcome`].
    pub(super) fn take_outcome(
        &mut self,
        response: Result<http::HttpResponse>,
        include_overlay: bool,
        effective_method: String,
        effective_url: String,
    ) -> ScriptOutcome {
        let observed_secrets = env::SecretMask::from_values(self.secret_mask_cache.clone());
        ScriptOutcome {
            response,
            report: Some(std::mem::take(&mut self.report)),
            overlay: if include_overlay {
                std::mem::take(&mut self.committed_ops)
            } else {
                Vec::new()
            },
            effective_method,
            effective_url,
            observed_secrets,
        }
    }
}

fn push_capped<T>(
    items: &mut Vec<T>,
    bytes: &mut usize,
    truncated: &mut bool,
    max_entries: usize,
    max_bytes: usize,
    build: impl FnOnce() -> (usize, T),
) {
    if items.len() >= max_entries {
        *truncated = true;
        return;
    }
    let (size, item) = build();
    if bytes.saturating_add(size) > max_bytes {
        *truncated = true;
        return;
    }
    *bytes = bytes.saturating_add(size);
    items.push(item);
}
