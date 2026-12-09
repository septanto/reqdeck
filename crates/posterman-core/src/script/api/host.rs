use super::super::{
    HookExecution, HookPhase, HookReport, LogEntry, LogLevel, MAX_LOG_BYTES, MAX_LOG_ENTRIES,
    OverlayOp, ScriptError, ScriptErrorKind, ScriptExecutionContext, ScriptOutcome, ScriptPlan,
    ScriptVars, TestResult, js,
};
use crate::{
    env::{self, VarLayer},
    http,
    response_ref::ResponseCache,
};
use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

pub(super) struct HostState {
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
    pub(super) report: HookReport,
    log_bytes: usize,
    pub(super) response_body: Option<Vec<u8>>,
}

impl HostState {
    pub(super) fn new(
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

    pub(super) fn active_overlay(&self) -> &ScriptVars {
        self.staged_overlay
            .as_ref()
            .unwrap_or(&self.working_overlay)
    }

    pub(super) fn refresh_secret_mask(&mut self) {
        let overlay_values: BTreeMap<String, String> = self
            .active_overlay()
            .iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        self.secret_mask_cache = self
            .variables
            .secret_mask_values(&self.accessed_process_vars, &overlay_values);
    }

    pub(super) fn begin_hook(&mut self) {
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

    pub(super) fn rollback_hook(&mut self) {
        self.staged_overlay = None;
        self.staged_ops.clear();
        self.refresh_secret_mask();
    }

    pub(super) fn mask(&self, text: &str) -> String {
        mask_secrets(text, &self.secret_mask_cache)
    }

    pub(super) fn mask_error(&self, mut err: ScriptError) -> ScriptError {
        err.message = self.mask(&err.message);
        err
    }

    pub(super) fn push_log(&mut self, level: LogLevel, raw_message: &str) {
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
        }
    }
}

pub(super) fn mask_secrets(text: &str, secrets: &[String]) -> String {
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
