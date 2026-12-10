//! Sidecar script discovery (`<file>.http.js`) and leading limit directive parsing.

use super::{
    MAX_MEMORY_BYTES, MAX_TIMEOUT_MS, MIN_MEMORY_BYTES, MIN_TIMEOUT_MS, ScriptLimits, ScriptPlan,
};
use crate::fs_safe;
use anyhow::{Result, bail};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

/// Maximum sidecar script file size (1 MiB).
pub const MAX_SCRIPT_BYTES: u64 = 1024 * 1024;

const MIN_MEMORY_MIB: u64 = (MIN_MEMORY_BYTES / (1024 * 1024)) as u64;
const MAX_MEMORY_MIB: u64 = (MAX_MEMORY_BYTES / (1024 * 1024)) as u64;

/// Map a `.http` workspace-relative path (`api/users.http`) to its sidecar (`api/users.http.js`).
pub fn sidecar_path(http_path: &Path) -> PathBuf {
    let mut os = OsString::from(http_path.as_os_str());
    os.push(".js");
    PathBuf::from(os)
}

/// Map a sidecar path (`api/users.http.js`) back to its paired `.http` file (`api/users.http`).
/// Returns `None` for non-sidecar paths (including bare `.http.js` without a stem).
pub fn http_path_for_sidecar(path: &Path) -> Option<PathBuf> {
    let file_name = path.file_name()?.to_str()?;
    let lower = file_name.to_ascii_lowercase();
    if !lower.ends_with(".http.js") || file_name.len() <= ".http.js".len() {
        return None;
    }
    let http_name = &file_name[..file_name.len() - ".js".len()];
    Some(match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(http_name),
        _ => PathBuf::from(http_name),
    })
}

/// Cheap existence check for a regular, non-symlink sidecar inside `root`.
/// Never opens, reads, parses, or executes the file.
pub fn has_sidecar(root: &Path, http_path: &Path) -> bool {
    let sidecar = sidecar_path(http_path);
    matches!(
        fs_safe::resolve_regular_no_symlinks(root, &sidecar),
        Ok(Some(_))
    )
}

/// Load and validate the sidecar script for `http_path`, if present.
///
/// - Missing sidecar: `Ok(None)`.
/// - Existing sidecar that fails safety, size, UTF-8, or directive checks: `Err(_)`,
///   blocking the send before any network access.
pub fn load(root: &Path, http_path: &Path) -> Result<Option<ScriptPlan>> {
    let sidecar = sidecar_path(http_path);
    let Some(full_path) = fs_safe::resolve_regular_no_symlinks(root, &sidecar)? else {
        return Ok(None);
    };
    let display = fs_safe::format_posix_path(&sidecar);
    let source = fs_safe::read_utf8_bounded(
        &full_path,
        MAX_SCRIPT_BYTES,
        &display,
        "1 MiB script file limit",
    )?;
    if source.contains('\0') {
        bail!("{display} must be UTF-8 text (contains NUL bytes)");
    }
    let limits = parse_directives(&source, &display)?;
    Ok(Some(ScriptPlan {
        path: sidecar,
        source,
        limits,
    }))
}

/// Generate a starter `<file>.http.js` sidecar scaffold, pre-populated with any `# @name`
/// request ids found in the paired `.http` file.
pub fn scaffold_sidecar(http_path: &Path, request_ids: &[String]) -> String {
    use std::fmt::Write;
    let posix = fs_safe::format_posix_path(http_path);
    let mut out = String::new();
    let _ = writeln!(out, "// Scripts for {posix}");
    let _ = writeln!(out, "// @timeout 1500");
    out.push('\n');
    out.push_str("posterman.script({\n");
    out.push_str("  before(req, ctx) {\n");
    out.push_str("    // Runs before every request in this file.\n");
    out.push_str("  },\n");
    out.push_str("  after(req, res, ctx) {\n");
    out.push_str("    log(`${req.method} ${req.url} -> ${res ? res.status : ctx.error}`);\n");
    out.push_str("  },\n");
    if !request_ids.is_empty() {
        out.push_str("  requests: {\n");
        let mut seen = std::collections::BTreeSet::new();
        for id in request_ids {
            if !seen.insert(id.as_str()) {
                continue;
            }
            let key = format_js_property_key(id);
            let test_name = serde_json::to_string(&format!("{id} succeeds"))
                .unwrap_or_else(|_| format!("\"{id} succeeds\""));
            let _ = writeln!(out, "    {key}: {{");
            out.push_str("      after(req, res, ctx) {\n");
            let _ = writeln!(out, "        test({test_name}, () => {{");
            out.push_str("          expect(res.status).toBe(200);\n");
            out.push_str("        });\n");
            out.push_str("      },\n");
            out.push_str("    },\n");
        }
        out.push_str("  },\n");
    } else {
        out.push_str(
            "  // Add `# @name my_request` above a request in the .http file to target it here:\n",
        );
        out.push_str("  // requests: {\n");
        out.push_str("  //   my_request: {\n");
        out.push_str("  //     after(req, res, ctx) {\n");
        out.push_str("  //       expect(res.status).toBe(200);\n");
        out.push_str("  //     },\n");
        out.push_str("  //   },\n");
        out.push_str("  // },\n");
    }
    out.push_str("});\n");
    out
}

fn format_js_property_key(id: &str) -> String {
    let valid_ident = id
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_' || ch == '$')
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '$');
    if valid_ident {
        id.to_owned()
    } else {
        serde_json::to_string(id).unwrap_or_else(|_| format!("\"{id}\""))
    }
}

fn parse_directives(source: &str, display: &str) -> Result<ScriptLimits> {
    let mut limits = ScriptLimits::default();
    let text = crate::strip_utf8_bom(source);
    for (index, raw_line) in text.lines().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(comment) = trimmed.strip_prefix("//") else {
            break;
        };
        let comment = comment.trim_start();
        let line_no = index + 1;
        if let Some(rest) = strip_directive_name(comment, "@timeout") {
            let token = rest.split_whitespace().next().unwrap_or_default();
            let raw_ms: u64 = token.parse().map_err(|_| {
                anyhow::anyhow!(
                    "Invalid @timeout directive in {display}:{line_no}: expected integer milliseconds"
                )
            })?;
            let clamped = raw_ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
            limits.timeout = Duration::from_millis(clamped);
        } else if let Some(rest) = strip_directive_name(comment, "@memory") {
            let token = rest.split_whitespace().next().unwrap_or_default();
            let raw_mib: u64 = token.parse().map_err(|_| {
                anyhow::anyhow!(
                    "Invalid @memory directive in {display}:{line_no}: expected integer MiB"
                )
            })?;
            let clamped = raw_mib.clamp(MIN_MEMORY_MIB, MAX_MEMORY_MIB);
            limits.memory_bytes = (clamped as usize) * 1024 * 1024;
        }
    }
    Ok(limits)
}

fn strip_directive_name<'a>(comment: &'a str, directive: &str) -> Option<&'a str> {
    let rest = comment.strip_prefix(directive)?;
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        Some(rest.trim_start())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn maps_http_and_sidecar_paths_both_ways() {
        assert_eq!(
            sidecar_path(Path::new("users.http")),
            PathBuf::from("users.http.js")
        );
        assert_eq!(
            sidecar_path(Path::new("api/v1/users.http")),
            PathBuf::from("api/v1/users.http.js")
        );
        assert_eq!(
            http_path_for_sidecar(Path::new("users.http.js")),
            Some(PathBuf::from("users.http"))
        );
        assert_eq!(
            http_path_for_sidecar(Path::new("api/v1/users.HTTP.JS")),
            Some(PathBuf::from("api/v1/users.HTTP"))
        );
        assert_eq!(http_path_for_sidecar(Path::new("users.js")), None);
        assert_eq!(http_path_for_sidecar(Path::new(".http.js")), None);
        assert_eq!(http_path_for_sidecar(Path::new("users.http")), None);
    }

    #[test]
    fn has_sidecar_and_missing_sidecar_return_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("api")).unwrap();
        fs::write(dir.path().join("api/users.http"), "GET http://localhost\n").unwrap();

        assert!(!has_sidecar(dir.path(), Path::new("api/users.http")));
        assert!(
            load(dir.path(), Path::new("api/users.http"))
                .unwrap()
                .is_none()
        );

        fs::write(
            dir.path().join("api/users.http.js"),
            "posterman.script({});\n",
        )
        .unwrap();
        assert!(has_sidecar(dir.path(), Path::new("api/users.http")));
        let plan = load(dir.path(), Path::new("api/users.http"))
            .unwrap()
            .expect("sidecar should load");
        assert_eq!(plan.path, PathBuf::from("api/users.http.js"));
        assert_eq!(plan.posix_path(), "api/users.http.js");
        assert_eq!(plan.limits, ScriptLimits::default());
    }

    #[test]
    fn parses_leading_directives_with_trailing_comments_and_clamps_both_ways() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.http"), "GET http://localhost\n").unwrap();

        // Low clamp + trailing text + BOM
        fs::write(
            dir.path().join("a.http.js"),
            "\u{feff}// header note\n\n// @timeout 10 ms (too low)\n// @memory 2 MiB # too low\nposterman.script({});\n// @timeout 1500\n",
        )
        .unwrap();
        let low = load(dir.path(), Path::new("a.http")).unwrap().unwrap();
        assert_eq!(low.limits.timeout, Duration::from_millis(MIN_TIMEOUT_MS));
        assert_eq!(low.limits.memory_bytes, MIN_MEMORY_BYTES);

        // High clamp (can only lower defaults, never raise them)
        fs::write(
            dir.path().join("a.http.js"),
            "// @timeout 999999 trailing\n// @memory 512 trailing\nposterman.script({});\n",
        )
        .unwrap();
        let high = load(dir.path(), Path::new("a.http")).unwrap().unwrap();
        assert_eq!(high.limits.timeout, Duration::from_millis(MAX_TIMEOUT_MS));
        assert_eq!(high.limits.memory_bytes, MAX_MEMORY_BYTES);

        // Valid values in range
        fs::write(
            dir.path().join("a.http.js"),
            "// @timeout 1200 // custom\n// @memory 24\nposterman.script({});\n",
        )
        .unwrap();
        let mid = load(dir.path(), Path::new("a.http")).unwrap().unwrap();
        assert_eq!(mid.limits.timeout, Duration::from_millis(1200));
        assert_eq!(mid.limits.memory_bytes, 24 * 1024 * 1024);

        // Invalid directive value blocks send with error
        fs::write(
            dir.path().join("a.http.js"),
            "// @timeout fast\nposterman.script({});\n",
        )
        .unwrap();
        assert!(load(dir.path(), Path::new("a.http")).is_err());
    }

    #[test]
    fn rejects_oversize_non_utf8_and_non_regular_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("big.http"), "GET http://localhost\n").unwrap();
        let oversized = vec![b'a'; (MAX_SCRIPT_BYTES as usize) + 1];
        fs::write(dir.path().join("big.http.js"), oversized).unwrap();
        let err = format!("{:#}", load(dir.path(), Path::new("big.http")).unwrap_err());
        assert!(err.contains("1 MiB"), "err={err}");

        fs::write(dir.path().join("bin.http"), "GET http://localhost\n").unwrap();
        fs::write(dir.path().join("bin.http.js"), [0xff, 0xfe, 0x00]).unwrap();
        let err = format!("{:#}", load(dir.path(), Path::new("bin.http")).unwrap_err());
        assert!(err.contains("UTF-8"), "err={err}");

        fs::write(dir.path().join("dir.http"), "GET http://localhost\n").unwrap();
        fs::create_dir(dir.path().join("dir.http.js")).unwrap();
        assert!(!has_sidecar(dir.path(), Path::new("dir.http")));
        assert!(load(dir.path(), Path::new("dir.http")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_sidecar_even_inside_workspace() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("real.js"), "posterman.script({});\n").unwrap();
        fs::write(dir.path().join("users.http"), "GET http://localhost\n").unwrap();
        symlink(dir.path().join("real.js"), dir.path().join("users.http.js")).unwrap();

        assert!(!has_sidecar(dir.path(), Path::new("users.http")));
        let err = format!(
            "{:#}",
            load(dir.path(), Path::new("users.http")).unwrap_err()
        );
        assert!(err.contains("symlink"), "err={err}");
    }

    #[test]
    fn scaffolds_sidecar_with_named_requests_and_quoted_non_identifier_ids() {
        let with_ids = scaffold_sidecar(
            Path::new("api/users.http"),
            &[
                "login".into(),
                "create-user".into(),
                "login".into(),
                "quote\"and\\slash".into(),
            ],
        );
        assert!(with_ids.contains("// Scripts for api/users.http"));
        assert!(with_ids.contains("    login: {"));
        assert!(with_ids.contains("    \"create-user\": {"));
        assert!(with_ids.contains("test(\"quote\\\"and\\\\slash succeeds\", () => {"));
        assert_eq!(with_ids.matches("login: {").count(), 1);

        let empty = scaffold_sidecar(Path::new("plain.http"), &[]);
        assert!(empty.contains("posterman.script({"));
        assert!(empty.contains("# @name"));
    }
}
