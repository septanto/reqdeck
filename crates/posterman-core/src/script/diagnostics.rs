//! Live static and compile-only diagnostics for `<file>.http.js` sidecars.
//!
//! Never executes sidecar JavaScript. Directive checks and static hook lints compile
//! unconditionally; compile-only QuickJS syntax validation is gated behind
//! `#[cfg(feature = "scripting")]`.

use crate::{
    code_editor::LineIndex,
    highlight::{Span, TokenKind, js_spans},
    script::{
        MAX_MEMORY_BYTES, MAX_TIMEOUT_MS, MIN_MEMORY_BYTES, MIN_TIMEOUT_MS,
        catalog::decode_simple_js_string, discover::strip_directive_name,
    },
};
use std::collections::BTreeSet;

const MIN_MEMORY_MIB: u64 = (MIN_MEMORY_BYTES / (1024 * 1024)) as u64;
const MAX_MEMORY_MIB: u64 = (MAX_MEMORY_BYTES / (1024 * 1024)) as u64;

/// Severity of a script diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
}

/// A single diagnostic reported for a `.http.js` sidecar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptDiagnostic {
    /// 1-based line number.
    pub line: usize,
    /// Optional 1-based column number.
    pub col: Option<usize>,
    pub severity: DiagnosticSeverity,
    pub code: &'static str,
    pub message: String,
}

/// Workspace context passed into [`analyze`].
#[derive(Clone, Copy, Debug, Default)]
pub struct DiagnosticsContext<'a> {
    /// Workspace-relative POSIX path for the script (used for syntax error filenames).
    pub script_path: &'a str,
    /// Display name of the paired `.http` file if one exists (e.g. `"users.http"`).
    pub paired_http_name: Option<&'a str>,
    /// `# @name` request IDs from the paired `.http` file.
    pub paired_request_ids: Option<&'a [String]>,
    /// File-level `@var` names from the paired `.http` file.
    pub paired_file_var_names: Option<&'a BTreeSet<String>>,
}

/// Analyze `source` for directive errors/warnings, static hook mistakes, and
/// (when the `scripting` feature is enabled) compile-only JS syntax errors.
pub fn analyze(source: &str, ctx: DiagnosticsContext<'_>) -> Vec<ScriptDiagnostic> {
    let mut diags = Vec::new();
    let line_index = LineIndex::from_text(source);
    let spans = js_spans(source);

    check_directives(source, &mut diags);
    check_static_hooks(source, &line_index, &spans, ctx, &mut diags);

    #[cfg(feature = "scripting")]
    check_syntax_compile_only(source, ctx.script_path, &mut diags);

    diags.sort_by(|a, b| {
        a.line
            .cmp(&b.line)
            .then_with(|| a.severity.cmp(&b.severity))
            .then_with(|| a.code.cmp(b.code))
            .then_with(|| a.message.cmp(&b.message))
    });
    diags.dedup_by(|a, b| a.line == b.line && a.code == b.code && a.message == b.message);
    diags
}

fn check_directives(source: &str, diags: &mut Vec<ScriptDiagnostic>) {
    let text = crate::strip_utf8_bom(source);
    for (idx, raw_line) in text.lines().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(comment) = trimmed.strip_prefix("//") else {
            break;
        };
        let comment = comment.trim_start();
        let line = idx + 1;
        if let Some(rest) = strip_directive_name(comment, "@timeout") {
            let token = rest.split_whitespace().next().unwrap_or_default();
            match token.parse::<u64>() {
                Ok(raw_ms) => {
                    let clamped = raw_ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
                    if clamped != raw_ms {
                        diags.push(ScriptDiagnostic {
                            line,
                            col: None,
                            severity: DiagnosticSeverity::Warning,
                            code: "directive.clamped-timeout",
                            message: format!(
                                "@timeout {raw_ms} ms is outside {MIN_TIMEOUT_MS}–{MAX_TIMEOUT_MS} ms and will be clamped to {clamped} ms."
                            ),
                        });
                    }
                }
                Err(_) => {
                    diags.push(ScriptDiagnostic {
                        line,
                        col: None,
                        severity: DiagnosticSeverity::Error,
                        code: "directive.invalid-timeout",
                        message: format!(
                            "Invalid @timeout directive: expected integer milliseconds ({MIN_TIMEOUT_MS}–{MAX_TIMEOUT_MS})."
                        ),
                    });
                }
            }
        } else if let Some(rest) = strip_directive_name(comment, "@memory") {
            let token = rest.split_whitespace().next().unwrap_or_default();
            match token.parse::<u64>() {
                Ok(raw_mib) => {
                    let clamped = raw_mib.clamp(MIN_MEMORY_MIB, MAX_MEMORY_MIB);
                    if clamped != raw_mib {
                        diags.push(ScriptDiagnostic {
                            line,
                            col: None,
                            severity: DiagnosticSeverity::Warning,
                            code: "directive.clamped-memory",
                            message: format!(
                                "@memory {raw_mib} MiB is outside {MIN_MEMORY_MIB}–{MAX_MEMORY_MIB} MiB and will be clamped to {clamped} MiB."
                            ),
                        });
                    }
                }
                Err(_) => {
                    diags.push(ScriptDiagnostic {
                        line,
                        col: None,
                        severity: DiagnosticSeverity::Error,
                        code: "directive.invalid-memory",
                        message: format!(
                            "Invalid @memory directive: expected integer MiB ({MIN_MEMORY_MIB}–{MAX_MEMORY_MIB})."
                        ),
                    });
                }
            }
        }
    }
}

/// Lightweight non-trivia token slice extracted from `js_spans` for static hook checks.
#[derive(Clone, Debug)]
struct Tok<'a> {
    text: &'a str,
    start: usize,
    kind: TokenKind,
}

fn tokenize_non_trivia<'a>(source: &'a str, spans: &[Span]) -> Vec<Tok<'a>> {
    let mut out = Vec::new();
    for span in spans {
        if span.kind == TokenKind::Comment {
            continue;
        }
        let Some(slice) = source.get(span.range.clone()) else {
            continue;
        };
        if span.kind == TokenKind::String {
            out.push(Tok {
                text: slice,
                start: span.range.start,
                kind: TokenKind::String,
            });
            continue;
        }

        // Split plain/punctuation spans into individual punctuation symbols and identifiers
        // so `request("id", {` yields clean tokens `request`, `(`, `"id"`, `,`, `{`.
        let bytes = slice.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_whitespace() {
                i += 1;
                continue;
            }
            if is_ident_start(bytes[i]) {
                let s = i;
                i += 1;
                while i < bytes.len() && is_ident_continue(bytes[i]) {
                    i += 1;
                }
                out.push(Tok {
                    text: &slice[s..i],
                    start: span.range.start + s,
                    kind: span.kind,
                });
            } else {
                let ch = slice[i..].chars().next().expect("valid UTF-8");
                let len = ch.len_utf8();
                out.push(Tok {
                    text: &slice[i..i + len],
                    start: span.range.start + i,
                    kind: TokenKind::Plain,
                });
                i += len;
            }
        }
    }
    out
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn check_static_hooks(
    source: &str,
    line_index: &LineIndex,
    spans: &[Span],
    ctx: DiagnosticsContext<'_>,
    diags: &mut Vec<ScriptDiagnostic>,
) {
    let tokens = tokenize_non_trivia(source, spans);
    let mut seen_top_hooks: BTreeSet<&'static str> = BTreeSet::new();
    let mut seen_request_ids: BTreeSet<String> = BTreeSet::new();
    let paired_name = ctx.paired_http_name.unwrap_or("the paired .http file");

    let mut brace_depth = 0usize;
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = &tokens[i];
        match tok.text {
            "{" => {
                brace_depth += 1;
                i += 1;
                continue;
            }
            "}" => {
                brace_depth = brace_depth.saturating_sub(1);
                i += 1;
                continue;
            }
            _ => {}
        }

        let preceded_by_dot = i > 0 && tokens[i - 1].text == ".";

        // Check `vars.set("<name>", ...)` shadowing anywhere in the file.
        if !preceded_by_dot
            && tok.text == "vars"
            && let Some(file_vars) = ctx.paired_file_var_names
            && tokens.get(i + 1).is_some_and(|t| t.text == ".")
            && tokens.get(i + 2).is_some_and(|t| t.text == "set")
            && tokens.get(i + 3).is_some_and(|t| t.text == "(")
            && let Some(arg) = tokens.get(i + 4)
            && arg.kind == TokenKind::String
            && let Some(var_name) = decode_simple_js_string(arg.text)
            && file_vars.contains(&var_name)
        {
            let line = line_index.byte_to_line(arg.start) + 1;
            diags.push(ScriptDiagnostic {
                line,
                col: None,
                severity: DiagnosticSeverity::Warning,
                code: "vars.shadowed-by-file",
                message: format!(
                    "Shadowed by `@{var_name}` in `{paired_name}` (file variables take precedence)."
                ),
            });
        }

        // Top-level hook registrations only (`brace_depth == 0`, not a property access).
        if brace_depth == 0 && !preceded_by_dot && tokens.get(i + 1).is_some_and(|t| t.text == "(")
        {
            match tok.text {
                "beforeEach" | "afterEach" | "onError" => {
                    let hook_name: &'static str = match tok.text {
                        "beforeEach" => "beforeEach",
                        "afterEach" => "afterEach",
                        _ => "onError",
                    };
                    let line = line_index.byte_to_line(tok.start) + 1;
                    if !seen_top_hooks.insert(hook_name) {
                        diags.push(ScriptDiagnostic {
                            line,
                            col: None,
                            severity: DiagnosticSeverity::Error,
                            code: "hook.duplicate",
                            message: format!(
                                "Duplicate `{hook_name}` hook; only one top-level `{hook_name}` may be registered per file."
                            ),
                        });
                    }
                    if tokens.get(i + 2).is_some_and(|t| t.text == "async") {
                        let async_line = line_index.byte_to_line(tokens[i + 2].start) + 1;
                        diags.push(ScriptDiagnostic {
                            line: async_line,
                            col: None,
                            severity: DiagnosticSeverity::Error,
                            code: "hook.async",
                            message: "Posterman script hooks must be synchronous; async hooks fail at runtime."
                                .to_owned(),
                        });
                    }
                }
                "request" => {
                    if let Some(arg) = tokens.get(i + 2)
                        && arg.kind == TokenKind::String
                        && let Some(id) = decode_simple_js_string(arg.text)
                    {
                        let line = line_index.byte_to_line(arg.start) + 1;
                        if !seen_request_ids.insert(id.clone()) {
                            diags.push(ScriptDiagnostic {
                                line,
                                col: None,
                                severity: DiagnosticSeverity::Error,
                                code: "request.duplicate-id",
                                message: format!(
                                    "Duplicate `request(\"{id}\", ...)` registration."
                                ),
                            });
                        } else if let Some(paired_ids) = ctx.paired_request_ids
                            && !paired_ids.iter().any(|p| p == &id)
                        {
                            diags.push(ScriptDiagnostic {
                                line,
                                col: None,
                                severity: DiagnosticSeverity::Warning,
                                code: "request.unmatched-id",
                                message: format!("No `# @name {id}` found in `{paired_name}`."),
                            });
                        }

                        // Inspect second argument object literal `{ ... }` if present.
                        if tokens.get(i + 3).is_some_and(|t| t.text == ",")
                            && tokens.get(i + 4).is_some_and(|t| t.text == "{")
                        {
                            inspect_request_hook_object(&tokens, i + 4, line_index, diags);
                        }
                    }
                }
                _ => {}
            }
        }

        i += 1;
    }
}

/// Inspect the top-level keys of `request("<id>", { ... })` starting at the `{` token.
fn inspect_request_hook_object(
    tokens: &[Tok<'_>],
    open_brace_idx: usize,
    line_index: &LineIndex,
    diags: &mut Vec<ScriptDiagnostic>,
) {
    let mut i = open_brace_idx + 1;
    let mut depth = 1usize;
    let mut expect_key = true;

    while i < tokens.len() && depth > 0 {
        let tok = &tokens[i];
        match tok.text {
            "{" | "(" | "[" => {
                depth += 1;
                expect_key = false;
                i += 1;
                continue;
            }
            "}" | ")" | "]" => {
                depth -= 1;
                if depth == 1 && tok.text == "}" {
                    // End of a method body `{ ... }` inside the hook object.
                    expect_key = true;
                }
                i += 1;
                continue;
            }
            "," if depth == 1 => {
                expect_key = true;
                i += 1;
                continue;
            }
            _ => {}
        }

        if depth == 1 && expect_key {
            let mut key_idx = i;
            let mut method_is_async = false;
            if tok.text == "async"
                && tokens
                    .get(i + 1)
                    .is_some_and(|next| next.text != ":" && next.text != "(")
            {
                method_is_async = true;
                key_idx = i + 1;
            }

            if let Some(key_tok) = tokens.get(key_idx) {
                let key_name = if key_tok.kind == TokenKind::String {
                    decode_simple_js_string(key_tok.text)
                } else if key_tok
                    .text
                    .as_bytes()
                    .first()
                    .is_some_and(|&b| is_ident_start(b))
                {
                    Some(key_tok.text.to_owned())
                } else {
                    None
                };

                if let Some(name) = key_name {
                    let is_valid = matches!(name.as_str(), "before" | "after" | "onError");
                    if !is_valid {
                        let line = line_index.byte_to_line(key_tok.start) + 1;
                        diags.push(ScriptDiagnostic {
                            line,
                            col: None,
                            severity: DiagnosticSeverity::Error,
                            code: "request.unknown-hook",
                            message: format!(
                                "Unknown hook key `{name}` in `request(...)`; expected `before`, `after`, or `onError`."
                            ),
                        });
                    }
                    if method_is_async {
                        let line = line_index.byte_to_line(tok.start) + 1;
                        diags.push(ScriptDiagnostic {
                            line,
                            col: None,
                            severity: DiagnosticSeverity::Error,
                            code: "hook.async",
                            message: "Posterman script hooks must be synchronous; async hooks fail at runtime."
                                .to_owned(),
                        });
                    } else if tokens.get(key_idx + 1).is_some_and(|t| t.text == ":")
                        && tokens.get(key_idx + 2).is_some_and(|t| t.text == "async")
                    {
                        let line = line_index.byte_to_line(tokens[key_idx + 2].start) + 1;
                        diags.push(ScriptDiagnostic {
                            line,
                            col: None,
                            severity: DiagnosticSeverity::Error,
                            code: "hook.async",
                            message: "Posterman script hooks must be synchronous; async hooks fail at runtime."
                                .to_owned(),
                        });
                    }
                }
            }
            expect_key = false;
            i = key_idx + 1;
            continue;
        }

        i += 1;
    }
}

#[cfg(feature = "scripting")]
fn check_syntax_compile_only(source: &str, script_path: &str, diags: &mut Vec<ScriptDiagnostic>) {
    use crate::script::{DEFAULT_STACK_BYTES, ScriptLimits, discover, js};
    use rquickjs::{CatchResultExt, qjs};
    use std::{
        ffi::CString,
        sync::{Arc, atomic::AtomicBool},
        time::Duration,
    };

    if (source.len() as u64) > discover::MAX_SCRIPT_BYTES {
        return;
    }
    let Ok(src_c) = CString::new(source) else {
        return;
    };
    let filename = if script_path.is_empty() {
        "script.http.js"
    } else {
        script_path
    };
    let Ok(file_c) = CString::new(filename) else {
        return;
    };

    let limits = ScriptLimits {
        memory_bytes: 16 * 1024 * 1024,
        stack_bytes: DEFAULT_STACK_BYTES,
        timeout: Duration::from_millis(100),
    };
    let Ok((_rt, context, interrupt)) = js::runtime(limits, Arc::new(AtomicBool::new(false)))
    else {
        return;
    };

    context.with(|ctx| {
        let raw_ctx = ctx.as_raw().as_ptr();
        let flags = (qjs::JS_EVAL_FLAG_COMPILE_ONLY | qjs::JS_EVAL_FLAG_STRICT) as i32;
        let val = unsafe {
            qjs::JS_Eval(
                raw_ctx,
                src_c.as_ptr(),
                source.len() as _,
                file_c.as_ptr(),
                flags,
            )
        };
        if unsafe { qjs::JS_IsException(val) } {
            let err: rquickjs::Result<()> = Err(rquickjs::Error::Exception);
            if let Err(caught) = err.catch(&ctx) {
                let mapped = js::map_caught_error(caught, Some(filename), &interrupt);
                let line = mapped.location.as_ref().map_or(1, |loc| loc.line.max(1));
                diags.push(ScriptDiagnostic {
                    line,
                    col: None,
                    severity: DiagnosticSeverity::Error,
                    code: "js.syntax",
                    message: mapped.message,
                });
            }
        } else {
            unsafe {
                qjs::JS_FreeValue(raw_ctx, val);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_directive_errors_and_clamping_warnings() {
        let src = "// @timeout nope\n// @memory 128\n// @timeout 10\nbeforeEach(() => {});\n";
        let diags = analyze(src, DiagnosticsContext::default());

        assert!(diags.iter().any(|d| {
            d.line == 1
                && d.severity == DiagnosticSeverity::Error
                && d.code == "directive.invalid-timeout"
        }));
        assert!(diags.iter().any(|d| {
            d.line == 2
                && d.severity == DiagnosticSeverity::Warning
                && d.code == "directive.clamped-memory"
        }));
        assert!(diags.iter().any(|d| {
            d.line == 3
                && d.severity == DiagnosticSeverity::Warning
                && d.code == "directive.clamped-timeout"
        }));
    }

    #[test]
    fn reports_async_duplicate_unmatched_unknown_keys_and_shadowed_vars() {
        let src = r#"
beforeEach(async (req) => {
  vars.set("base_url", "https://override");
});
beforeEach((req) => {});
request("login", {
  async after(res) {},
  bogus() {},
});
request("login", {});
request("typo", {
  before: async (req) => {},
});
"#;
        let paired_ids = vec!["login".to_owned()];
        let file_vars: BTreeSet<String> = ["base_url".to_owned()].into_iter().collect();
        let diags = analyze(
            src,
            DiagnosticsContext {
                script_path: "api.http.js",
                paired_http_name: Some("api.http"),
                paired_request_ids: Some(&paired_ids),
                paired_file_var_names: Some(&file_vars),
            },
        );

        let codes: Vec<&str> = diags.iter().map(|d| d.code).collect();
        assert!(codes.contains(&"hook.async"));
        assert!(codes.contains(&"vars.shadowed-by-file"));
        assert!(codes.contains(&"hook.duplicate"));
        assert!(codes.contains(&"request.unknown-hook"));
        assert!(codes.contains(&"request.duplicate-id"));
        assert!(codes.contains(&"request.unmatched-id"));
        assert_eq!(codes.iter().filter(|&&c| c == "hook.async").count(), 3);
    }

    #[cfg(feature = "scripting")]
    #[test]
    fn compile_only_syntax_check_catches_errors_and_never_executes_top_level_code() {
        // Syntax error on line 2.
        let bad = "const ok = 1;\nfunction broken( {\n";
        let diags = analyze(
            bad,
            DiagnosticsContext {
                script_path: "broken.http.js",
                ..Default::default()
            },
        );
        assert!(
            diags
                .iter()
                .any(|d| d.code == "js.syntax" && d.severity == DiagnosticSeverity::Error),
            "expected syntax diagnostic, got {diags:?}"
        );

        // Valid syntax with top-level infinite loop & throw must NEVER execute!
        let side_effect = "while (true) {} throw new Error('must not execute');\n";
        let diags_clean = analyze(
            side_effect,
            DiagnosticsContext {
                script_path: "safe.http.js",
                ..Default::default()
            },
        );
        assert!(
            diags_clean.is_empty(),
            "compile-only check must not execute top-level code: {diags_clean:?}"
        );
    }
}
