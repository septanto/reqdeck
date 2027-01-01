use base64::Engine as _;
use reqdeck_core::{
    env, fs_safe,
    response_format::header_content_type,
    runner::{Listing, RunResult, StepProgress, StepResult, StepStatus, truncate_utf8_bytes},
    script::LogLevel,
};
use serde::Serialize;
use std::{
    io::Write,
    path::{Path, PathBuf},
};

pub const SCHEMA_VERSION: u32 = 1;

pub struct OutputOptions {
    pub json: bool,
    pub max_body: Option<usize>,
    pub show_secrets: bool,
    pub fail_on_http_error: bool,
}

pub fn has_http_error(result: &RunResult) -> bool {
    result
        .steps
        .iter()
        .any(|step| step.response.as_ref().is_some_and(|r| r.status >= 400))
}

pub fn run_passed(result: &RunResult, fail_on_http_error: bool) -> bool {
    result.all_passed() && (!fail_on_http_error || !has_http_error(result))
}

pub fn render_list(
    workspace: &Path,
    listing: &Listing,
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> std::io::Result<()> {
    if listing.skipped_files > 0 {
        let noun = if listing.skipped_files == 1 {
            "file"
        } else {
            "files"
        };
        writeln!(
            stderr,
            "Warning: skipped {} unreadable or oversized .http {noun}",
            listing.skipped_files
        )?;
    }

    if json {
        #[derive(Serialize)]
        struct JsonListing<'a> {
            schema_version: u32,
            workspace: String,
            requests: Vec<JsonListedRequest<'a>>,
            skipped_files: usize,
        }
        #[derive(Serialize)]
        struct JsonListedRequest<'a> {
            file: String,
            index: usize,
            name: &'a str,
            request_id: Option<&'a str>,
            method: Option<&'a str>,
            url: Option<&'a str>,
            has_sidecar: bool,
            parse_error: Option<&'a str>,
        }
        let payload = JsonListing {
            schema_version: SCHEMA_VERSION,
            workspace: workspace.display().to_string(),
            requests: listing
                .requests
                .iter()
                .map(|r| JsonListedRequest {
                    file: fs_safe::format_posix_path(&r.file),
                    index: r.index,
                    name: &r.name,
                    request_id: r.request_id.as_deref(),
                    method: r.method.as_deref(),
                    url: r.url.as_deref(),
                    has_sidecar: r.has_sidecar,
                    parse_error: r.parse_error.as_deref(),
                })
                .collect(),
            skipped_files: listing.skipped_files,
        };
        serde_json::to_writer_pretty(&mut *stdout, &payload).map_err(std::io::Error::other)?;
        writeln!(stdout)?;
        return Ok(());
    }

    if listing.requests.is_empty() {
        writeln!(stdout, "No requests found.")?;
        return Ok(());
    }

    for req in &listing.requests {
        let file = fs_safe::format_posix_path(&req.file);
        let id_tag = req
            .request_id
            .as_deref()
            .map(|id| format!(" @{id}"))
            .unwrap_or_default();
        let script_tag = if req.has_sidecar { " [script]" } else { "" };
        match (req.method.as_deref(), req.url.as_deref()) {
            (Some(method), Some(url)) => {
                writeln!(
                    stdout,
                    "{file}  #{}  {method} {url}  ({}{id_tag}){script_tag}",
                    req.index, req.name
                )?;
            }
            _ => {
                let err = req.parse_error.as_deref().unwrap_or("parse error");
                writeln!(
                    stdout,
                    "{file}  #{}  INVALID  ({}{id_tag}){script_tag}  — {err}",
                    req.index, req.name
                )?;
            }
        }
    }
    Ok(())
}

pub fn render_envs(
    workspace: &Path,
    envs: &[PathBuf],
    json: bool,
    stdout: &mut dyn Write,
) -> std::io::Result<()> {
    if json {
        #[derive(Serialize)]
        struct JsonEnvs {
            schema_version: u32,
            workspace: String,
            environments: Vec<JsonEnv>,
        }
        #[derive(Serialize)]
        struct JsonEnv {
            name: String,
            path: String,
        }
        let payload = JsonEnvs {
            schema_version: SCHEMA_VERSION,
            workspace: workspace.display().to_string(),
            environments: envs
                .iter()
                .map(|p| JsonEnv {
                    name: env::env_label(p),
                    path: fs_safe::format_posix_path(p),
                })
                .collect(),
        };
        serde_json::to_writer_pretty(&mut *stdout, &payload).map_err(std::io::Error::other)?;
        writeln!(stdout)?;
        return Ok(());
    }

    if envs.is_empty() {
        writeln!(stdout, "No environments found.")?;
        return Ok(());
    }

    for path in envs {
        writeln!(
            stdout,
            "{}  ({})",
            env::env_label(path),
            fs_safe::format_posix_path(path)
        )?;
    }
    Ok(())
}

/// Report a finished step while later ones are still pending. Single-request runs stay quiet:
/// their result follows right away.
pub fn render_progress(
    step: &StepResult,
    progress: StepProgress,
    show_secrets: bool,
    stderr: &mut dyn Write,
) -> std::io::Result<()> {
    if progress.total < 2 {
        return Ok(());
    }
    let mut outcome = match &step.response {
        Some(response) => response.status.to_string(),
        None => status_label(step.status).to_owned(),
    };
    if step.response.is_some() && step.status != StepStatus::Passed {
        outcome.push_str(&format!(" [{}]", status_label(step.status)));
    }
    let line = format!(
        "[{}/{}] {} {} -> {outcome}",
        progress.position,
        progress.total,
        step.method.as_deref().unwrap_or("?"),
        step.name
    );
    let line = if show_secrets { line } else { step.mask(&line) };
    writeln!(stderr, "{line}")?;
    stderr.flush()
}

pub fn render_run(
    result: &RunResult,
    opts: &OutputOptions,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> std::io::Result<()> {
    for warning in &result.warnings {
        writeln!(stderr, "Warning: {warning}")?;
    }

    if opts.json {
        return render_run_json(result, opts, stdout);
    }

    render_run_text(result, opts, stdout, stderr)
}

fn render_run_text(
    result: &RunResult,
    opts: &OutputOptions,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> std::io::Result<()> {
    let single_request = result.planned_steps == 1;

    for step in &result.steps {
        let method = step.method.as_deref().unwrap_or("?");
        let label = match step.request_id.as_deref() {
            Some(id) if id != step.name => format!("{} (@{id})", step.name),
            _ => step.name.clone(),
        };

        if let Some(resp) = &step.response {
            let mut summary = format!(
                "{method} {label} -> {} {} ({} ms)",
                resp.status,
                resp.reason,
                resp.elapsed.as_millis()
            );
            if let Some(report) = &step.report
                && report.test_count() > 0
            {
                let passed = report.passed_count();
                let total = report.test_count();
                summary.push_str(&format!(" [{passed}/{total} checks passed]"));
            }
            if step.status != StepStatus::Passed {
                summary.push_str(&format!(" [{}]", status_label(step.status)));
            }
            writeln!(stdout, "{summary}")?;
        } else {
            writeln!(stdout, "{method} {label} -> {}", status_label(step.status))?;
        }

        for warning in &step.warnings {
            writeln!(stderr, "Warning: {}", mask_if_needed(step, warning, opts))?;
        }

        if let Some(report) = &step.report {
            if report.warnings_truncated {
                writeln!(
                    stderr,
                    "Note: more script warnings were dropped (limit reached)"
                )?;
            }
            for test in &report.tests {
                if test.passed {
                    writeln!(stdout, "  PASS {}", mask_if_needed(step, &test.name, opts))?;
                } else {
                    let name = mask_if_needed(step, &test.name, opts);
                    match (&test.error, &test.location) {
                        (Some(err), Some(loc)) => writeln!(
                            stdout,
                            "  FAIL {name}: {} ({loc})",
                            mask_if_needed(step, err, opts)
                        )?,
                        (Some(err), None) => {
                            writeln!(stdout, "  FAIL {name}: {}", mask_if_needed(step, err, opts))?
                        }
                        (None, Some(loc)) => writeln!(stdout, "  FAIL {name} ({loc})")?,
                        (None, None) => writeln!(stdout, "  FAIL {name}")?,
                    }
                }
            }
            if report.tests_truncated {
                writeln!(
                    stdout,
                    "  ... more checks not shown (limit reached): {} passed, {} failed",
                    report.dropped_passed_tests, report.dropped_failed_tests
                )?;
            }
            for hook in &report.hooks {
                if let Some(err) = &hook.error {
                    writeln!(
                        stdout,
                        "  SCRIPT [{}]: {}",
                        hook.phase.label(),
                        mask_if_needed(step, &err.to_string(), opts)
                    )?;
                }
            }
            for entry in &report.logs {
                let prefix = match entry.level {
                    LogLevel::Log => "LOG",
                    LogLevel::Warn => "WARN",
                    LogLevel::Error => "ERROR",
                };
                writeln!(
                    stderr,
                    "  [{prefix}] {}",
                    mask_if_needed(step, &entry.message, opts)
                )?;
            }
            if report.logs_truncated {
                writeln!(
                    stderr,
                    "Note: more script logs were dropped (limit reached)"
                )?;
            }
        }

        if let Some(err) = &step.error
            && step.status != StepStatus::ChecksFailed
        {
            writeln!(stdout, "  ERROR: {}", mask_if_needed(step, err, opts))?;
        }

        if single_request
            && let Some(resp) = &step.response
            && !resp.body.is_empty()
        {
            writeln!(stdout)?;
            match std::str::from_utf8(&resp.body) {
                Ok(text) => {
                    let (shown, truncated) = match opts.max_body {
                        Some(limit) => truncate_utf8_bytes(text, limit),
                        None => (text, false),
                    };
                    stdout.write_all(shown.as_bytes())?;
                    if !shown.ends_with('\n') && !shown.is_empty() {
                        writeln!(stdout)?;
                    }
                    if truncated {
                        writeln!(
                            stderr,
                            "Note: body truncated ({} of {} bytes shown)",
                            shown.len(),
                            resp.body.len()
                        )?;
                    }
                }
                Err(_) => {
                    let ct =
                        header_content_type(&resp.headers).unwrap_or("application/octet-stream");
                    match opts.max_body {
                        Some(limit) if resp.body.len() > limit => {
                            writeln!(
                                stdout,
                                "<binary body: {} bytes, content-type: {ct}, truncated to {limit} bytes>",
                                resp.body.len()
                            )?;
                        }
                        _ => {
                            writeln!(
                                stdout,
                                "<binary body: {} bytes, content-type: {ct}>",
                                resp.body.len()
                            )?;
                        }
                    }
                }
            }
        }
    }

    if result.stopped_early {
        writeln!(
            stderr,
            "Stopped after {}/{} requests.",
            result.steps.len(),
            result.planned_steps
        )?;
    }

    Ok(())
}

fn render_run_json(
    result: &RunResult,
    opts: &OutputOptions,
    stdout: &mut dyn Write,
) -> std::io::Result<()> {
    #[derive(Serialize)]
    struct JsonRun {
        schema_version: u32,
        file: String,
        environment: Option<String>,
        passed: bool,
        total: usize,
        stopped_early: bool,
        warnings: Vec<String>,
        steps: Vec<JsonStep>,
    }

    #[derive(Serialize)]
    struct JsonStep {
        index: usize,
        name: String,
        request_id: Option<String>,
        method: Option<String>,
        url: Option<String>,
        status: &'static str,
        cached_as: Option<String>,
        response: Option<JsonResponse>,
        checks: Vec<JsonCheck>,
        checks_passed: usize,
        checks_failed: usize,
        checks_truncated: bool,
        script_errors: Vec<JsonScriptError>,
        warnings: Vec<String>,
        warnings_truncated: bool,
        logs: Vec<JsonLog>,
        logs_truncated: bool,
        error: Option<String>,
    }

    #[derive(Serialize)]
    struct JsonResponse {
        status: u16,
        reason: String,
        elapsed_ms: u64,
        headers: Vec<(String, String)>,
        body: String,
        body_encoding: &'static str,
        body_bytes: usize,
        body_truncated: bool,
    }

    #[derive(Serialize)]
    struct JsonCheck {
        name: String,
        passed: bool,
        error: Option<String>,
        location: Option<String>,
    }

    #[derive(Serialize)]
    struct JsonScriptError {
        phase: &'static str,
        message: String,
        location: Option<String>,
    }

    #[derive(Serialize)]
    struct JsonLog {
        level: &'static str,
        message: String,
    }

    let steps = result
        .steps
        .iter()
        .map(|step| {
            let url = step
                .effective_url
                .as_deref()
                .map(|u| mask_if_needed(step, u, opts));
            let response = step.response.as_ref().map(|resp| {
                let headers = resp
                    .headers
                    .iter()
                    .map(|(k, v)| {
                        if !opts.show_secrets && env::is_sensitive_header(k) {
                            (k.clone(), "***".to_owned())
                        } else {
                            (k.clone(), mask_if_needed(step, v, opts))
                        }
                    })
                    .collect();

                let (body, body_encoding, body_truncated) = match std::str::from_utf8(&resp.body) {
                    Ok(text) => {
                        let (slice, truncated) = match opts.max_body {
                            Some(limit) => truncate_utf8_bytes(text, limit),
                            None => (text, false),
                        };
                        (slice.to_owned(), "utf8", truncated)
                    }
                    Err(_) => {
                        let (slice, truncated) = match opts.max_body {
                            Some(limit) if resp.body.len() > limit => (&resp.body[..limit], true),
                            _ => (resp.body.as_slice(), false),
                        };
                        let encoded = base64::engine::general_purpose::STANDARD.encode(slice);
                        (encoded, "base64", truncated)
                    }
                };

                JsonResponse {
                    status: resp.status,
                    reason: resp.reason.clone(),
                    elapsed_ms: resp.elapsed.as_millis().min(u64::MAX as u128) as u64,
                    headers,
                    body,
                    body_encoding,
                    body_bytes: resp.body.len(),
                    body_truncated,
                }
            });

            let (checks, logs) = match &step.report {
                Some(report) => {
                    let checks = report
                        .tests
                        .iter()
                        .map(|t| JsonCheck {
                            name: mask_if_needed(step, &t.name, opts),
                            passed: t.passed,
                            error: t.error.as_deref().map(|e| mask_if_needed(step, e, opts)),
                            location: t.location.as_ref().map(ToString::to_string),
                        })
                        .collect();
                    let logs = report
                        .logs
                        .iter()
                        .map(|l| JsonLog {
                            level: match l.level {
                                LogLevel::Log => "log",
                                LogLevel::Warn => "warn",
                                LogLevel::Error => "error",
                            },
                            message: mask_if_needed(step, &l.message, opts),
                        })
                        .collect();
                    (checks, logs)
                }
                None => (Vec::new(), Vec::new()),
            };

            let report = step.report.as_ref();
            let script_errors = report
                .into_iter()
                .flat_map(|r| &r.hooks)
                .filter_map(|hook| {
                    let err = hook.error.as_ref()?;
                    Some(JsonScriptError {
                        phase: hook.phase.label(),
                        message: mask_if_needed(step, &err.message, opts),
                        location: err.location.as_ref().map(ToString::to_string),
                    })
                })
                .collect();
            let warnings = step
                .warnings
                .iter()
                .map(|w| mask_if_needed(step, w, opts))
                .collect();
            let error = step.error.as_deref().map(|e| mask_if_needed(step, e, opts));

            JsonStep {
                index: step.index,
                name: step.name.clone(),
                request_id: step.request_id.clone(),
                method: step.method.clone(),
                url,
                status: status_label(step.status),
                cached_as: step.cached_as.clone(),
                response,
                checks,
                checks_passed: report.map_or(0, |r| r.passed_count()),
                checks_failed: report.map_or(0, |r| r.failed_test_count()),
                checks_truncated: report.is_some_and(|r| r.tests_truncated),
                script_errors,
                warnings,
                warnings_truncated: report.is_some_and(|r| r.warnings_truncated),
                logs,
                logs_truncated: report.is_some_and(|r| r.logs_truncated),
                error,
            }
        })
        .collect();

    let payload = JsonRun {
        schema_version: SCHEMA_VERSION,
        file: fs_safe::format_posix_path(&result.file),
        environment: result.environment.as_deref().map(env::env_label),
        passed: run_passed(result, opts.fail_on_http_error),
        total: result.planned_steps,
        stopped_early: result.stopped_early,
        warnings: result.warnings.clone(),
        steps,
    };

    serde_json::to_writer_pretty(&mut *stdout, &payload).map_err(std::io::Error::other)?;
    writeln!(stdout)
}

fn mask_if_needed(step: &StepResult, text: &str, opts: &OutputOptions) -> String {
    if opts.show_secrets {
        text.to_owned()
    } else {
        step.mask(text)
    }
}

fn status_label(status: StepStatus) -> &'static str {
    match status {
        StepStatus::Passed => "passed",
        StepStatus::ChecksFailed => "checks_failed",
        StepStatus::ScriptError => "script_error",
        StepStatus::Aborted => "aborted",
        StepStatus::TransportError => "transport_error",
        StepStatus::PrepareError => "prepare_error",
        StepStatus::Cancelled => "cancelled",
    }
}
