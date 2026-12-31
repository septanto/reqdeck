//! Shared UI-agnostic diagnostic and editor line-marker types for `.http` and `.http.js` files.

use crate::script::HookReport;
use std::path::Path;

/// Severity of a diagnostic or editor line marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
}

/// A single syntax or static-analysis diagnostic reported for an editor buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// 1-based line number.
    pub line: usize,
    pub severity: DiagnosticSeverity,
    pub code: &'static str,
    pub message: String,
}

/// A normalized, 0-based line marker ready for gutter highlighting and tooltips.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineMarker {
    /// 0-based line index in the editor buffer.
    pub line: usize,
    pub severity: DiagnosticSeverity,
    pub message: String,
}

pub(crate) fn sort_and_dedup_diagnostics(diags: &mut Vec<Diagnostic>) {
    diags.sort_by(|a, b| {
        a.line
            .cmp(&b.line)
            .then_with(|| a.severity.cmp(&b.severity))
            .then_with(|| a.code.cmp(b.code))
            .then_with(|| a.message.cmp(&b.message))
    });
    diags.dedup_by(|a, b| a.line == b.line && a.code == b.code && a.message == b.message);
}

fn sort_and_dedup_markers(markers: &mut Vec<LineMarker>) {
    markers.sort_by(|a, b| {
        a.line
            .cmp(&b.line)
            .then_with(|| a.severity.cmp(&b.severity))
            .then_with(|| a.message.cmp(&b.message))
    });
    markers.dedup();
}

/// Convert 1-based diagnostics into sorted, deduplicated 0-based [`LineMarker`]s.
pub fn collect_line_markers(diags: &[Diagnostic]) -> Vec<LineMarker> {
    let mut markers: Vec<LineMarker> = diags
        .iter()
        .map(|d| LineMarker {
            line: d.line.saturating_sub(1),
            severity: d.severity,
            message: d.message.clone(),
        })
        .collect();
    sort_and_dedup_markers(&mut markers);
    markers
}

/// Merge static script diagnostics with runtime hook/test failures from the last [`HookReport`]
/// for `buffer_path`, producing sorted, deduplicated 0-based [`LineMarker`]s.
pub fn collect_script_line_markers(
    buffer_path: &Path,
    buffer_dirty: bool,
    diags: &[Diagnostic],
    report: Option<&HookReport>,
) -> Vec<LineMarker> {
    let mut markers: Vec<LineMarker> = diags
        .iter()
        .map(|d| LineMarker {
            line: d.line.saturating_sub(1),
            severity: d.severity,
            message: d.message.clone(),
        })
        .collect();

    if let Some(report) = report
        && report.script_path.as_deref() == Some(buffer_path)
    {
        let prefix = if buffer_dirty { "Last run: " } else { "" };
        for hook in &report.hooks {
            if let Some(err) = &hook.error
                && let Some(loc) = &err.location
            {
                markers.push(LineMarker {
                    line: loc.line.saturating_sub(1),
                    severity: DiagnosticSeverity::Error,
                    message: format!("{prefix}{}", err.message),
                });
            }
        }
        for test in &report.tests {
            if !test.passed
                && let Some(loc) = &test.location
            {
                let msg = test
                    .error
                    .as_deref()
                    .map(|e| format!("{prefix}Test `{}` failed: {e}", test.name))
                    .unwrap_or_else(|| format!("{prefix}Test `{}` failed", test.name));
                markers.push(LineMarker {
                    line: loc.line.saturating_sub(1),
                    severity: DiagnosticSeverity::Error,
                    message: msg,
                });
            }
        }
    }

    sort_and_dedup_markers(&mut markers);
    markers
}

/// Count `(errors, warnings)` across a slice of [`LineMarker`]s.
pub fn count_marker_severities(markers: &[LineMarker]) -> (usize, usize) {
    let mut errors = 0usize;
    let mut warnings = 0usize;
    for marker in markers {
        match marker.severity {
            DiagnosticSeverity::Error => errors += 1,
            DiagnosticSeverity::Warning => warnings += 1,
        }
    }
    (errors, warnings)
}
