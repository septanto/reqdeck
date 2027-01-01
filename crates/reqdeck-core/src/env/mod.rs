mod discover;
mod expand;
mod parse;

pub(crate) use discover::is_env_file_path;
pub use discover::{discover, known_names_with_overlay};
pub use expand::ResolvedRequest;
pub use parse::{
    file_variable_names_lossy, file_variables, file_variables_lossy, is_valid_name, parse_env,
    parse_process_env_ref,
};

use anyhow::Result;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub type Values = BTreeMap<String, String>;

/// Provenance layer indicating where a variable value was defined.
///
/// Precedence (highest first): `Script` → `File` → `Environment`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VarLayer {
    /// Set by a script (`vars.set`) in the active session overlay. Highest precedence; inserted literally.
    Script,
    /// Declared with `@name = value` inside the active `.http` file.
    File,
    /// Loaded from a selected `env/<name>.env` file.
    Environment(PathBuf),
}

impl VarLayer {
    /// Short display label for hover badges and override lists (`"Session"`, `"File @var"`,
    /// or the POSIX workspace-relative path of the `.env` file).
    pub fn short_label(&self) -> String {
        match self {
            VarLayer::Script => "Session".into(),
            VarLayer::File => "File @var".into(),
            VarLayer::Environment(path) => crate::fs_safe::format_posix_path(path.as_path()),
        }
    }
}

/// Extract the display stem label for an environment file path (e.g., `env/dev.env` → `"dev"`).
pub fn env_label(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Merge environment/session variable names with file-level `@var` declarations.
/// Returns `None` when `layers` is `None` (snapshot failed to load, so unknown
/// names are not painted red).
pub fn known_variables(
    full_text: &str,
    layers: Option<&std::collections::BTreeSet<String>>,
) -> Option<std::collections::BTreeSet<String>> {
    let layers = layers?;
    let mut known = layers.clone();
    known.extend(file_variable_names_lossy(full_text));
    Some(known)
}

/// Compact one-line preview for a variable value (newlines become `↵`, control chars `·`),
/// truncated to at most `max_chars` characters with a trailing `…` if longer.
pub fn value_preview(value: &str, max_chars: usize) -> String {
    let mut chars = value.chars().map(|ch| match ch {
        '\n' => '↵',
        '\r' => ' ',
        ch if ch.is_control() => '·',
        ch => ch,
    });
    let mut preview: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        preview.push('…');
    }
    preview
}

/// Returns `true` when `name` matches common secret variable naming patterns
/// (`*SECRET*`, `*TOKEN*`, `*KEY*`, `*PASS*`, `*AUTH*`, `*CREDENTIAL*`).
pub fn is_secret_name(name: &str) -> bool {
    ["SECRET", "TOKEN", "KEY", "PASS", "AUTH", "CREDENTIAL"]
        .iter()
        .any(|needle| crate::contains_ascii_case_insensitive(name, needle))
}

/// Returns `true` when `name` is an HTTP header that commonly carries credentials or session
/// tokens and should be redacted in masked CLI/diagnostic output.
pub fn is_sensitive_header(name: &str) -> bool {
    const SENSITIVE: &[&str] = &[
        "authorization",
        "proxy-authorization",
        "cookie",
        "set-cookie",
        "www-authenticate",
        "proxy-authenticate",
        "x-api-key",
        "api-key",
        "x-auth-token",
        "x-access-token",
        "x-session-token",
        "x-csrf-token",
        "x-xsrf-token",
    ];
    let trimmed = name.trim();
    SENSITIVE
        .iter()
        .any(|header| trimmed.eq_ignore_ascii_case(header))
}

/// Replace all occurrences of `secrets` in `text` with `"***"`, including copies in which any
/// of the characters are percent-encoded (or a space is written as `+`), as in URLs and forms.
///
/// `secrets` should be sorted longest-first (as returned by
/// [`Variables::secret_mask_values`]) so a secret containing a shorter secret
/// is masked as a single token.
pub fn mask_secrets(text: &str, secrets: &[String]) -> String {
    if secrets.is_empty() || text.is_empty() {
        return text.to_owned();
    }
    let mut masked = text.to_owned();
    for secret in secrets {
        if secret.is_empty() {
            continue;
        }
        if masked.contains(secret.as_str()) {
            masked = masked.replace(secret.as_str(), "***");
        }
        if masked.contains(['%', '+']) {
            masked = mask_encoded(&masked, secret.as_bytes());
        }
    }
    masked
}

/// Mask URL-encoded copies of a single non-empty `secret`.
fn mask_encoded(text: &str, secret: &[u8]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        let matched = encoded_prefix_len(rest.as_bytes(), secret).and_then(|len| rest.get(len..));
        if let Some(after) = matched {
            out.push_str("***");
            rest = after;
        } else {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

/// Length of the prefix of `text` that spells `secret`, where each secret byte may appear
/// literally, as `%XX`, or as `+` for a space.
fn encoded_prefix_len(text: &[u8], secret: &[u8]) -> Option<usize> {
    let mut pos = 0;
    // Where a literal `%` in the secret could also be read as the start of an escape,
    // remember the other reading and retry from there.
    let mut literal_percent: Vec<(usize, usize)> = Vec::new();
    let mut matched = 0;
    loop {
        let Some(&expected) = secret.get(matched) else {
            return Some(pos);
        };
        let byte = text.get(pos).copied();
        let escaped = byte == Some(b'%')
            && text.get(pos + 1..pos + 3).is_some_and(|hex| {
                let digit = |b: u8| char::from(b).to_digit(16);
                digit(hex[0]).zip(digit(hex[1]))
                    == Some((u32::from(expected >> 4), u32::from(expected & 15)))
            });
        if escaped {
            if expected == b'%' {
                literal_percent.push((pos + 1, matched + 1));
            }
            pos += 3;
        } else if byte == Some(expected) || (expected == b' ' && byte == Some(b'+')) {
            pos += 1;
        } else {
            (pos, matched) = literal_percent.pop()?;
            continue;
        }
        matched += 1;
    }
}

/// Opaque collection of secret values (`>= 4` chars, deduplicated, sorted longest-first)
/// carried alongside request execution results so output layers can mask diagnostics,
/// URLs, and headers without exposing the raw secret strings via [`std::fmt::Debug`] or
/// serialization.
#[derive(Clone, Default)]
pub struct SecretMask {
    values: Vec<String>,
}

impl std::fmt::Debug for SecretMask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretMask({} entries)", self.values.len())
    }
}

impl SecretMask {
    /// Build a [`SecretMask`] from arbitrary candidate secret strings, keeping only values
    /// with at least 4 Unicode scalar values, deduplicated and sorted longest-first.
    pub fn from_values(values: impl IntoIterator<Item = String>) -> Self {
        let mut unique = std::collections::BTreeSet::new();
        for value in values {
            if value.chars().count() >= 4 {
                unique.insert(value);
            }
        }
        let mut list: Vec<String> = unique.into_iter().collect();
        list.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        Self { values: list }
    }

    /// Merge all secret values from `other` into `self`, preserving longest-first ordering.
    pub fn merge(&mut self, other: &SecretMask) {
        if other.values.is_empty() {
            return;
        }
        let mut combined = self.values.clone();
        combined.extend(other.values.iter().cloned());
        *self = Self::from_values(combined);
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    #[cfg(feature = "scripting")]
    pub(crate) fn into_values(self) -> Vec<String> {
        self.values
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Mask all known secret values inside `text` with `"***"`.
    pub fn mask(&self, text: &str) -> String {
        mask_secrets(text, &self.values)
    }
}

/// Returns `true` when a variable from `layer` with `name` must be masked in UI previews:
/// secret-named variables from `env/*.env` files or script session overlays.
pub fn is_masked_var(layer: &VarLayer, name: &str) -> bool {
    !matches!(layer, VarLayer::File) && is_secret_name(name)
}

/// Result of inspecting an explicit OS process environment variable (`{{$env.NAME}}`)
/// for UI hover previews.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessEnvInspection {
    /// Process environment value, or `None` when `masked`.
    pub value: Option<String>,
    /// `true` when the variable name matches [`is_secret_name`].
    pub masked: bool,
}

/// Result of inspecting a single variable for UI hover previews.
///
/// Any variable that is itself secret or transitively expands a secret variable has
/// `masked = true` and `value = None` so plaintext secrets are never exposed to preview UIs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VarInspection {
    /// Expanded value (or raw stored value if expansion failed), or `None` when `masked`.
    pub value: Option<String>,
    pub layer: VarLayer,
    /// `false` when the stored value could not be fully expanded (for example, it contains
    /// a response reference or an undefined variable).
    pub expanded: bool,
    /// `true` when the variable itself or any transitively expanded variable is secret.
    pub masked: bool,
    /// Lower-precedence layers that also define this variable (in precedence order).
    pub overrides: Vec<VarLayer>,
}

/// Summary of a single variable across active layers (`Session`, `File`, `Environment`)
/// for the Variables Inspector UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VarEntrySummary {
    pub name: String,
    pub winning_layer: VarLayer,
    /// Expanded value (or raw stored value if expansion failed), or `None` when `masked`.
    pub value: Option<String>,
    pub expanded: bool,
    pub masked: bool,
    /// Lower-precedence layers that also define this variable (in precedence order).
    pub overrides: Vec<VarLayer>,
}

#[derive(Clone, Debug)]
pub struct Variables {
    /// Session script overlay (`vars.set`), highest precedence and inserted literally.
    script_overlay: Values,
    /// File-level `@var = value` declarations in the active `.http` file.
    file_entries: Values,
    /// Selected `env/<name>.env` entries.
    env_entries: Values,
    env_path: Option<PathBuf>,
    /// OS process environment snapshot, accessed strictly via `{{$env.NAME}}` / `vars.env(NAME)`.
    process_env: Values,
}

impl Variables {
    pub fn load_with_overlay(
        root: &Path,
        selected: Option<&Path>,
        source: &str,
        overlay: &Values,
    ) -> Result<Self> {
        Ok(Self::from_layers_with_overlay(
            file_variables(source)?,
            overlay.clone(),
            discover::selected_values(root, selected)?,
            selected.map(Path::to_path_buf),
            discover::process_values(),
        ))
    }

    /// Best-effort variant of [`Self::load_with_overlay`] for editor hover inspection and
    /// the Variables Inspector: skips incomplete `@var` declarations in `source` so typing
    /// doesn't break previews for all other valid variables.
    pub fn load_with_overlay_lossy(
        root: &Path,
        selected: Option<&Path>,
        source: &str,
        overlay: &Values,
    ) -> Result<Self> {
        Ok(Self::from_layers_with_overlay(
            file_variables_lossy(source),
            overlay.clone(),
            discover::selected_values(root, selected)?,
            selected.map(Path::to_path_buf),
            discover::process_values(),
        ))
    }

    /// Script overlay values active at the time these variables were constructed.
    pub fn script_overlay(&self) -> &Values {
        &self.script_overlay
    }

    #[cfg(test)]
    fn names(&self) -> std::collections::BTreeSet<String> {
        self.script_overlay
            .keys()
            .chain(self.file_entries.keys())
            .chain(self.env_entries.keys())
            .cloned()
            .collect()
    }

    #[cfg(test)]
    fn from_layers(file: Values, environment: Values, process: Values) -> Self {
        Self::from_layers_with_overlay(
            file,
            Values::new(),
            environment,
            Some(PathBuf::from("env/default.env")),
            process,
        )
    }

    /// Construct layered variables with explicit precedence:
    /// `script overlay (literal) → file @var → env/*.env`.
    ///
    /// `process` is stored separately and accessed only via explicit `{{$env.NAME}}`
    /// placeholders or `vars.env("NAME")` in scripts.
    pub fn from_layers_with_overlay(
        file: Values,
        script_overlay: Values,
        environment: Values,
        env_path: Option<PathBuf>,
        process: Values,
    ) -> Self {
        Self {
            script_overlay,
            file_entries: file,
            env_entries: environment,
            env_path,
            process_env: process,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::response_ref::ResponseCache;
    use expand::{MAX_DEPTH, MAX_EXPANSION_BYTES};
    use std::{collections::BTreeSet, fs};

    fn values(entries: &[(&str, &str)]) -> Values {
        entries
            .iter()
            .map(|(key, value)| ((*key).into(), (*value).into()))
            .collect()
    }

    #[test]
    fn precedence_is_session_then_file_then_environment_with_explicit_process_env() {
        let vars = Variables::from_layers_with_overlay(
            values(&[("all", "file"), ("file_only", "file"), ("empty", "")]),
            values(&[("all", "session"), ("session_only", "session")]),
            values(&[
                ("all", "env"),
                ("file_only", "env"),
                ("env_only", "env"),
                ("empty", "fallback"),
            ]),
            Some(PathBuf::from("env/dev.env")),
            values(&[
                ("PROC_VAL", "from-os"),
                ("PROC_LITERAL", "{{env_only}}"),
                ("USER", "os-user"),
            ]),
        );
        assert_eq!(
            vars.interpolate(
                "{{all}}/{{session_only}}/{{file_only}}/{{env_only}}/{{empty}}/{{$env.PROC_VAL}}/{{$env.PROC_LITERAL}}"
            )
            .unwrap(),
            "session/session/file/env//from-os/{{env_only}}"
        );
        // Plain {{USER}} does NOT fall back to OS process env.
        let err = format!("{:#}", vars.interpolate("{{USER}}").unwrap_err());
        assert!(err.contains("Undefined variable: USER"), "{err}");
        // Missing explicit process env reports a clear error.
        let err = format!("{:#}", vars.interpolate("{{$env.MISSING}}").unwrap_err());
        assert!(
            err.contains("Process environment variable 'MISSING' is not set"),
            "{err}"
        );
        // Incomplete or invalid $env references fail cleanly.
        for bad in ["{{$env}}", "{{$env.}}", "{{$env.bad name}}"] {
            assert!(vars.interpolate(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_env_quotes_equals_comments_bom_and_crlf() {
        let vars = parse_env("\u{feff}# note\r\n// note\r\nKEY = a=b#literal\r\nEMPTY=\r\nQUOTED=\" space \"\r\nKEY=last\r\n").unwrap();
        assert_eq!(vars["KEY"], "last");
        assert_eq!(vars["EMPTY"], "");
        assert_eq!(vars["QUOTED"], " space ");
        for text in [
            "missing equals",
            "=secret",
            "BAD KEY=value",
            "KEY=\"secret",
            "KEY=\0",
            "export",
            "export = secret",
            "export =secret",
        ] {
            let error = format!("{:#}", parse_env(text).unwrap_err());
            assert!(!error.contains("secret"), "{text}: {error}");
        }
        assert_eq!(parse_env("export_token=x\n").unwrap()["export_token"], "x");
        assert_eq!(
            parse_env("export KEY = \"secret\"\n").unwrap()["KEY"],
            "secret"
        );
        assert_eq!(file_variables("@export = x\n").unwrap()["export"], "x");
    }

    #[test]
    fn file_variables_are_global_but_body_declarations_are_literal() {
        let vars = file_variables("@base = first\n### One\n@name = demo\nGET {{base}}\n\n@body = literal\n### Two\n@base = last\nGET {{base}}\nX-Test: @header = literal\n").unwrap();
        assert_eq!(vars["base"], "last");
        assert_eq!(vars["name"], "demo");
        assert!(!vars.contains_key("body"));
        assert!(!vars.contains_key("header"));
        assert_eq!(
            file_variables("@json = \"quoted\"\n").unwrap()["json"],
            "\"quoted\""
        );
    }

    #[test]
    fn recursively_resolves_unicode_and_rejects_missing_cycles_and_bad_placeholders() {
        let vars = Variables::from_layers(
            values(&[
                ("base", "http://{{host}}"),
                ("host", "localhost"),
                ("имя", "世界"),
                ("a", "{{b}}"),
                ("b", "{{a}}"),
            ]),
            Values::new(),
            Values::new(),
        );
        assert_eq!(
            vars.interpolate("{{ base }}/{{имя}}/{{host}}").unwrap(),
            "http://localhost/世界/localhost"
        );
        for text in ["{{missing}}", "{{a}}", "{{}}", "{{bad name}}", "{{host"] {
            assert!(vars.interpolate(text).is_err());
        }
    }

    #[test]
    fn discovery_and_loading_read_gitignored_env_files_fresh_and_ignore_dotenv_local() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join(".gitignore"), "env/\n.env.local\n").unwrap();
        fs::write(dir.path().join("env/prod.env"), "base=http://prod\n").unwrap();
        fs::write(dir.path().join("env/dev.env"), "base=http://dev\n").unwrap();
        // Workspace-root .env.local is no longer loaded automatically.
        fs::write(dir.path().join(".env.local"), "token=ignored\n").unwrap();
        assert_eq!(
            discover(dir.path()).unwrap(),
            [PathBuf::from("env/dev.env"), PathBuf::from("env/prod.env")]
        );
        let vars = Variables::load_with_overlay(
            dir.path(),
            Some(Path::new("env/dev.env")),
            "@path = users",
            &Values::new(),
        )
        .unwrap();
        assert_eq!(
            vars.interpolate("{{base}}/{{path}}").unwrap(),
            "http://dev/users"
        );
        assert!(vars.interpolate("{{token}}").is_err());
        fs::write(dir.path().join("env/dev.env"), "base=http://changed").unwrap();
        assert_eq!(
            Variables::load_with_overlay(
                dir.path(),
                Some(Path::new("env/dev.env")),
                "",
                &Values::new()
            )
            .unwrap()
            .interpolate("{{base}}")
            .unwrap(),
            "http://changed"
        );
        assert!(
            Variables::load_with_overlay(
                dir.path(),
                Some(Path::new("env/missing.env")),
                "",
                &Values::new()
            )
            .is_err()
        );
        assert!(
            Variables::load_with_overlay(
                dir.path(),
                Some(Path::new("../outside.env")),
                "",
                &Values::new()
            )
            .is_err()
        );
    }

    #[test]
    fn known_names_match_load_and_exclude_process_env_and_dotenv_local() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "selected=\n").unwrap();
        fs::write(dir.path().join(".env.local"), "secret=local\n").unwrap();
        let source = "@file = value\nGET {{file}}\n";
        let loaded = Variables::load_with_overlay(
            dir.path(),
            Some(Path::new("env/dev.env")),
            source,
            &Values::new(),
        )
        .unwrap();
        let known = known_names_with_overlay(
            dir.path(),
            Some(Path::new("env/dev.env")),
            source,
            std::iter::empty(),
        )
        .unwrap();
        assert_eq!(known, loaded.names());
        assert_eq!(known, BTreeSet::from(["selected".into(), "file".into()]));
        assert!(!known.contains("secret"));
        assert!(!known.contains("PATH"));
        assert!(
            known_names_with_overlay(
                dir.path(),
                Some(Path::new("../outside.env")),
                "",
                std::iter::empty()
            )
            .is_err()
        );
    }

    #[test]
    fn bounds_expansion_and_nesting() {
        let mut entries = values(&[("big", &"x".repeat(MAX_EXPANSION_BYTES))]);
        entries.insert("twice".into(), "{{big}}{{big}}".into());
        for i in 0..=MAX_DEPTH {
            entries.insert(format!("v{i}"), format!("{{{{v{}}}}}", i + 1));
        }
        let vars = Variables::from_layers(entries, Values::new(), Values::new());
        assert!(vars.interpolate("{{twice}}").is_err());
        assert!(vars.interpolate("{{v0}}").is_err());
    }

    #[test]
    fn tracks_variable_layer_provenance_overrides_and_secret_masking() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(
            dir.path().join("env/dev.env"),
            "shared=from-env\nenv_only=1\napi_token=s3cr3t-env\n",
        )
        .unwrap();
        let vars = Variables::load_with_overlay(
            dir.path(),
            Some(Path::new("env/dev.env")),
            "@shared = from-file\n@file_only = 2\n",
            &values(&[("shared", "from-session")]),
        )
        .unwrap();
        assert_eq!(vars.inspect("shared").unwrap().layer, VarLayer::Script);
        assert_eq!(vars.inspect("file_only").unwrap().layer, VarLayer::File);
        assert_eq!(
            vars.inspect("env_only").unwrap().layer,
            VarLayer::Environment(PathBuf::from("env/dev.env"))
        );
        let shared = vars.inspect("shared").unwrap();
        assert_eq!(shared.layer, VarLayer::Script);
        assert_eq!(shared.value.as_deref(), Some("from-session"));
        assert_eq!(
            shared.overrides,
            vec![
                VarLayer::File,
                VarLayer::Environment(PathBuf::from("env/dev.env")),
            ]
        );
        let secret = vars.inspect("api_token").unwrap();
        assert_eq!(
            secret.layer,
            VarLayer::Environment(PathBuf::from("env/dev.env"))
        );
        assert!(secret.masked);
        assert!(secret.value.is_none());
        assert!(!is_masked_var(
            &VarLayer::Environment(PathBuf::from("env/dev.env")),
            "env_only"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_env_file_symlinks_outside_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(outside.path().join("secret.env"), "token=secret").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.env"),
            dir.path().join("env/dev.env"),
        )
        .unwrap();
        let error = format!(
            "{:#}",
            known_names_with_overlay(
                dir.path(),
                Some(Path::new("env/dev.env")),
                "",
                std::iter::empty()
            )
            .unwrap_err()
        );
        assert!(!error.contains("secret"), "{error}");
        assert!(
            Variables::load_with_overlay(
                dir.path(),
                Some(Path::new("env/dev.env")),
                "",
                &Values::new()
            )
            .is_err()
        );
    }

    #[test]
    fn resolves_same_file_and_cross_file_response_refs_lazily_without_reexpanding_secrets() {
        use crate::response_ref::CachedResponse;

        let vars = Variables::from_layers(
            values(&[
                ("token", "{{getToken.response.body.$.access_token}}"),
                (
                    "cross",
                    "{{auth/login.http#getToken.response.body.access_token}}",
                ),
                ("injected", "{{evil.response.body.payload}}"),
                ("wrapped", "Bearer {{injected}}"),
            ]),
            values(&[("api_secret", "do-not-exfiltrate")]),
            Values::new(),
        );
        let mut responses = ResponseCache::default();

        // Lazy: resolving text that doesn't mention {{token}} succeeds before getToken runs.
        assert_eq!(
            vars.interpolate_with_responses(
                "POST http://localhost/token",
                Path::new("users.http"),
                &responses
            )
            .unwrap(),
            "POST http://localhost/token"
        );

        // Uncached request gives a clear actionable error.
        let missing_err = format!(
            "{:#}",
            vars.interpolate_with_responses(
                "Bearer {{cross}}",
                Path::new("users.http"),
                &responses
            )
            .unwrap_err()
        );
        assert!(
            missing_err.contains("'getToken' in auth/login.http has not been run yet"),
            "{missing_err}"
        );

        // Cache same-file, cross-file, and malicious server responses.
        responses.insert(
            PathBuf::from("users.http"),
            "getToken".into(),
            CachedResponse {
                status: 200,
                headers: vec![("X-Req-Id".into(), "req-99".into())],
                body: br#"{"access_token":"same-file-jwt"}"#.to_vec(),
            },
        );
        responses.insert(
            PathBuf::from("auth/login.http"),
            "getToken".into(),
            CachedResponse {
                status: 200,
                headers: vec![],
                body: br#"{"access_token":"cross-file-jwt"}"#.to_vec(),
            },
        );
        responses.insert(
            PathBuf::from("users.http"),
            "evil".into(),
            CachedResponse {
                status: 200,
                headers: vec![],
                body: br#"{"payload":"{{api_secret}}"}"#.to_vec(),
            },
        );

        assert_eq!(
            vars.interpolate_with_responses(
                "Bearer {{token}} / {{cross}} / {{getToken.response.headers.x-req-id}}",
                Path::new("users.http"),
                &responses
            )
            .unwrap(),
            "Bearer same-file-jwt / cross-file-jwt / req-99"
        );

        // Server-supplied `{{api_secret}}` must NEVER be expanded!
        assert_eq!(
            vars.interpolate_with_responses("{{wrapped}}", Path::new("users.http"), &responses)
                .unwrap(),
            "Bearer {{api_secret}}"
        );
    }

    #[test]
    fn bom_in_http_source_lossy_file_variables_and_case_insensitive_env_ext() {
        let bom_source = "\u{feff}@base = https://api.test\n@token = abc\nGET {{base}}\n";
        let vars = file_variables(bom_source).unwrap();
        assert_eq!(
            vars.get("base").map(String::as_str),
            Some("https://api.test")
        );
        assert_eq!(vars.get("token").map(String::as_str), Some("abc"));

        let typing = "\u{feff}@base = https://api.test\n@foo\n@token = abc\nGET {{base}}\n\n@in_body = nope\n";
        assert!(file_variables(typing).is_err());
        let lossy = file_variable_names_lossy(typing);
        assert!(lossy.contains("base"));
        assert!(lossy.contains("token"));
        assert!(!lossy.contains("foo"));
        assert!(!lossy.contains("in_body"));

        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/STAGING.ENV"), "base=https://staging\n").unwrap();
        let discovered = discover(dir.path()).unwrap();
        assert_eq!(discovered, [PathBuf::from("env/STAGING.ENV")]);
        let loaded = Variables::load_with_overlay(
            dir.path(),
            Some(Path::new("env/STAGING.ENV")),
            "",
            &Values::new(),
        )
        .unwrap();
        assert_eq!(loaded.interpolate("{{base}}").unwrap(), "https://staging");
    }

    #[test]
    fn script_overlay_wins_over_file_and_env_with_literal_non_expansion_and_secret_masking() {
        let vars = Variables::from_layers_with_overlay(
            values(&[("all", "file"), ("wrapped", "pre-{{scriptLiteral}}-post")]),
            values(&[
                ("all", "script"),
                ("fromScript", "script"),
                ("scriptLiteral", "{{envSecret}}"),
                ("api_token", "tok-from-script-999"),
                ("plain_id", "user-42"),
            ]),
            values(&[
                ("all", "env"),
                ("fromScript", "env"),
                ("fromEnv", "env"),
                ("envSecret", "super-env-secret"),
                ("tiny_key", "abc"),
            ]),
            Some(PathBuf::from("env/dev.env")),
            values(&[
                ("PROC_KEY", "proc-secret-key"),
                ("USER", "ordinary-user"),
                ("USED_PROC", "accessed-proc-val"),
            ]),
        );

        assert_eq!(vars.inspect("all").unwrap().layer, VarLayer::Script);
        assert_eq!(vars.inspect("fromScript").unwrap().layer, VarLayer::Script);
        assert_eq!(
            vars.interpolate("{{all}}/{{fromScript}}/{{fromEnv}}/{{wrapped}}")
                .unwrap(),
            "script/script/env/pre-{{envSecret}}-post"
        );

        let accessed = BTreeSet::from(["USED_PROC".to_owned()]);
        let extra = BTreeMap::from([("NEW_AUTH".to_owned(), "fresh-auth-value".to_owned())]);
        let secrets = vars.secret_mask_values(&accessed, &extra);
        assert!(secrets.contains(&"super-env-secret".to_owned()));
        assert!(secrets.contains(&"proc-secret-key".to_owned()));
        assert!(secrets.contains(&"accessed-proc-val".to_owned()));
        assert!(secrets.contains(&"tok-from-script-999".to_owned()));
        assert!(secrets.contains(&"fresh-auth-value".to_owned()));
        // Short (<4 chars), benign unaccessed process vars, and non-secret script/env vars are excluded.
        assert!(!secrets.contains(&"abc".to_owned()));
        assert!(!secrets.contains(&"ordinary-user".to_owned()));
        assert!(!secrets.contains(&"user-42".to_owned()));
        assert!(!secrets.contains(&"env".to_owned()));
        // Sorted longest-first.
        for pair in secrets.windows(2) {
            assert!(pair[0].len() >= pair[1].len());
        }
    }

    #[test]
    fn inspect_and_inspect_all_mask_direct_and_transitive_secrets_and_report_overrides() {
        let vars = Variables::from_layers_with_overlay(
            values(&[
                ("public_url", "https://{{host}}"),
                ("file_auth", "Bearer {{env_secret}}"),
                ("deep_chain", "{{mid}}"),
                ("mid", "prefix-{{$env.PROC_TOKEN}}"),
                ("script_wrapped", "Bearer {{script_api_key}}"),
                ("partial_secret", "{{env_secret}} {{missing}}"),
                ("literal_script_ref", "{{plain_script}}"),
                ("secret_override", "plain-file-value"),
            ]),
            values(&[
                ("script_api_key", "script-secret-xyz"),
                ("plain_script", "{{env_secret}}"),
            ]),
            values(&[
                ("host", "api.test"),
                ("env_secret", "super-env-secret"),
                ("secret_override", "shadowed-env-secret"),
                ("env_auth", "Token {{$env.PROC_TOKEN}}"),
            ]),
            Some(PathBuf::from("env/dev.env")),
            values(&[("PROC_TOKEN", "proc-secret-123"), ("USER", "ordinary-user")]),
        );

        let public = vars.inspect("public_url").unwrap();
        assert_eq!(public.value.as_deref(), Some("https://api.test"));
        assert_eq!(public.layer, VarLayer::File);
        assert!(public.expanded);
        assert!(!public.masked);
        assert!(public.overrides.is_empty());

        // Process env is only visible via inspect_process_env, not inspect().
        assert!(vars.inspect("USER").is_none());
        let proc_user = vars.inspect_process_env("USER").unwrap();
        assert_eq!(proc_user.value.as_deref(), Some("ordinary-user"));
        assert!(!proc_user.masked);
        let proc_tok = vars.inspect_process_env("PROC_TOKEN").unwrap();
        assert!(proc_tok.masked);
        assert!(proc_tok.value.is_none());

        // A file variable shadowing an env secret with a literal non-secret value is not masked
        // and records that it overrides Environment.
        let overridden = vars.inspect("secret_override").unwrap();
        assert_eq!(overridden.value.as_deref(), Some("plain-file-value"));
        assert_eq!(overridden.layer, VarLayer::File);
        assert!(!overridden.masked);
        assert_eq!(
            overridden.overrides,
            vec![VarLayer::Environment(PathBuf::from("env/dev.env"))]
        );

        // A non-secret script variable containing literal `{{env_secret}}` is never expanded,
        // so it does not leak any secret and stays unmasked.
        let literal_script = vars.inspect("literal_script_ref").unwrap();
        assert_eq!(literal_script.value.as_deref(), Some("{{env_secret}}"));
        assert!(!literal_script.masked);

        // Direct secrets in Env and Script are masked.
        for name in ["env_secret", "script_api_key"] {
            let info = vars.inspect(name).unwrap();
            assert!(info.masked, "{name} should be masked");
            assert!(info.value.is_none(), "{name} must not expose value");
        }

        // File and environment variables that transitively expand any secret (including $env.*) are masked too.
        for (name, expected_layer) in [
            ("file_auth", VarLayer::File),
            ("deep_chain", VarLayer::File),
            ("script_wrapped", VarLayer::File),
            ("partial_secret", VarLayer::File),
            (
                "env_auth",
                VarLayer::Environment(PathBuf::from("env/dev.env")),
            ),
        ] {
            let info = vars.inspect(name).unwrap();
            assert_eq!(info.layer, expected_layer);
            assert!(info.masked, "{name} should be transitively masked");
            assert!(info.value.is_none(), "{name} must not expose value");
        }

        // inspect_all returns sorted union of Session, File, and Environment (no process env)
        // and never exposes masked values.
        let all = vars.inspect_all();
        assert!(all.iter().all(|entry| entry.name != "USER"));
        assert!(all.iter().all(|entry| entry.name != "PROC_TOKEN"));
        assert!(
            all.iter()
                .all(|entry| !entry.masked || entry.value.is_none())
        );
        let by_name: BTreeMap<&str, &VarEntrySummary> =
            all.iter().map(|e| (e.name.as_str(), e)).collect();
        assert_eq!(
            by_name["public_url"].value.as_deref(),
            Some("https://api.test")
        );
        assert!(by_name["env_secret"].masked);
        assert_eq!(
            by_name["secret_override"].overrides,
            vec![VarLayer::Environment(PathBuf::from("env/dev.env"))]
        );
    }

    #[test]
    fn unsetting_script_overlay_falls_back_to_file_and_env_layers() {
        let vars = Variables::from_layers_with_overlay(
            values(&[
                ("shared", "file-val"),
                ("file_ref", "token={{token}} proc={{$env.USER}}"),
            ]),
            values(&[("shared", "script-shared"), ("token", "script-tok")]),
            values(&[("shared", "env-val"), ("token", "env-tok")]),
            Some(PathBuf::from("env/dev.env")),
            values(&[("USER", "os-user")]),
        );
        let responses = ResponseCache::default();

        // While active in overlay, Script wins over File and Env.
        let active_overlay = values(&[("shared", "script-shared"), ("token", "script-tok")]);
        let (val, layer, accessed) = vars
            .get_expanded_with_responses_and_overlay(
                "shared",
                Path::new("api.http"),
                &responses,
                Some(&active_overlay),
            )
            .unwrap()
            .unwrap();
        assert_eq!(val, "script-shared");
        assert_eq!(layer, VarLayer::Script);
        assert!(accessed.is_empty());

        // After unsetting from overlay, `shared` falls back to File and `token` falls back to Env.
        let empty_overlay = Values::new();
        let (shared_val, shared_layer, _) = vars
            .get_expanded_with_responses_and_overlay(
                "shared",
                Path::new("api.http"),
                &responses,
                Some(&empty_overlay),
            )
            .unwrap()
            .unwrap();
        assert_eq!(shared_val, "file-val");
        assert_eq!(shared_layer, VarLayer::File);

        let (tok_val, tok_layer, _) = vars
            .get_expanded_with_responses_and_overlay(
                "token",
                Path::new("api.http"),
                &responses,
                Some(&empty_overlay),
            )
            .unwrap()
            .unwrap();
        assert_eq!(tok_val, "env-tok");
        assert_eq!(
            tok_layer,
            VarLayer::Environment(PathBuf::from("env/dev.env"))
        );

        let (expanded, _, accessed) = vars
            .get_expanded_with_responses_and_overlay(
                "file_ref",
                Path::new("api.http"),
                &responses,
                Some(&empty_overlay),
            )
            .unwrap()
            .unwrap();
        assert_eq!(expanded, "token=env-tok proc=os-user");
        assert!(accessed.contains("USER"));
    }

    #[test]
    fn resolve_request_rejects_multipart_crlf_injection_and_duplicate_content_type() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut file_vars = Values::new();
        file_vars.insert("bad_name".into(), "x.txt\r\nEvil: 1".into());
        let vars = Variables::from_layers(file_vars, Values::new(), Values::new());
        let responses = crate::response_ref::ResponseCache::default();

        let req_crlf = crate::parser::Request {
            method: "POST".into(),
            url: "https://example.com/upload".into(),
            version: None,
            headers: vec![(
                "Content-Type".into(),
                "multipart/form-data; boundary=B".into(),
            )],
            body: Some(
                "--B\nContent-Disposition: form-data; name=\"f\"; filename=\"{{bad_name}}\"\n\nhi\n--B--"
                    .into(),
            ),
        };
        let err = vars
            .resolve_request_with_tracking(req_crlf, root, Path::new("api.http"), &responses)
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("Invalid multipart part header value"),
            "{err:#}"
        );

        let req_dup_ct = crate::parser::Request {
            method: "POST".into(),
            url: "https://example.com/upload".into(),
            version: None,
            headers: vec![
                (
                    "Content-Type".into(),
                    "multipart/form-data; boundary=B".into(),
                ),
                (
                    "Content-Type".into(),
                    "multipart/form-data; boundary=B".into(),
                ),
            ],
            body: Some("--B\nContent-Disposition: form-data; name=\"a\"\n\nhi\n--B--".into()),
        };
        let err = vars
            .resolve_request_with_tracking(req_dup_ct, root, Path::new("api.http"), &responses)
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("multiple Content-Type headers"),
            "{err:#}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn discover_rejects_symlinked_env_folder_even_inside_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/secret.env"), "SECRET=1\n").unwrap();
        std::os::unix::fs::symlink(root.join(".git"), root.join("env")).unwrap();

        let err = discover(root).unwrap_err();
        assert!(format!("{err:#}").contains("symlink"), "{err:#}");

        // Also reject roots inside .git or .reqdeck.
        assert!(discover(&root.join(".git")).is_err());
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        fn var_name() -> impl Strategy<Value = String> {
            "[a-zA-Z_][a-zA-Z0-9_.-]{0,12}"
        }

        fn plain_value() -> impl Strategy<Value = String> {
            "[a-zA-Z0-9:/._ -]{0,24}"
        }

        fn secret_name() -> impl Strategy<Value = String> {
            (
                "[a-zA-Z_][a-zA-Z0-9_]{0,6}",
                prop_oneof![
                    Just("SECRET"),
                    Just("secret"),
                    Just("Token"),
                    Just("API_KEY"),
                    Just("pass"),
                    Just("Auth"),
                    Just("credential"),
                ],
                "[a-zA-Z0-9_]{0,6}",
            )
                .prop_map(|(pre, mid, post)| format!("{pre}{mid}{post}"))
        }

        proptest! {
            #[test]
            fn layer_precedence_and_literal_non_reexpansion(
                name in var_name(),
                script_val in prop::option::of(plain_value()),
                file_val in prop::option::of(plain_value()),
                env_val in prop::option::of(plain_value()),
                proc_val in plain_value(),
            ) {
                let mut script = Values::new();
                let mut file = Values::new();
                let mut environment = Values::new();
                let mut process = Values::new();

                if let Some(ref v) = script_val {
                    // Wrap with {{...}} to prove script values are NEVER re-expanded.
                    script.insert(name.clone(), format!("{{{{{v}}}}}"));
                }
                if let Some(ref v) = file_val {
                    file.insert(name.clone(), v.clone());
                }
                if let Some(ref v) = env_val {
                    environment.insert(name.clone(), v.clone());
                }
                process.insert(name.clone(), format!("{{{{{proc_val}}}}}"));

                let vars = Variables::from_layers_with_overlay(
                    file,
                    script,
                    environment,
                    Some(PathBuf::from("env/dev.env")),
                    process,
                );

                // Plain {{name}} follows Script > File > Environment and NEVER reads process_env.
                let placeholder = format!("{{{{{name}}}}}");
                match (&script_val, &file_val, &env_val) {
                    (Some(s), _, _) => {
                        let expected = format!("{{{{{s}}}}}");
                        prop_assert_eq!(vars.interpolate(&placeholder).unwrap(), expected);
                        prop_assert_eq!(vars.inspect(&name).unwrap().layer, VarLayer::Script);
                    }
                    (None, Some(f), _) => {
                        prop_assert_eq!(vars.interpolate(&placeholder).unwrap(), f.as_str());
                        prop_assert_eq!(vars.inspect(&name).unwrap().layer, VarLayer::File);
                    }
                    (None, None, Some(e)) => {
                        prop_assert_eq!(vars.interpolate(&placeholder).unwrap(), e.as_str());
                        prop_assert!(matches!(vars.inspect(&name).unwrap().layer, VarLayer::Environment(_)));
                    }
                    (None, None, None) => {
                        prop_assert!(vars.interpolate(&placeholder).is_err());
                        prop_assert!(vars.inspect(&name).is_none());
                    }
                }

                // Explicit {{$env.name}} always returns literal process_env without re-expansion.
                let proc_placeholder = format!("{{{{$env.{name}}}}}");
                prop_assert_eq!(
                    vars.interpolate(&proc_placeholder).unwrap(),
                    format!("{{{{{proc_val}}}}}")
                );
            }

            #[test]
            fn secrets_from_env_script_and_process_are_always_masked_including_transitively(
                sec_name in secret_name(),
                secret_val in "[a-zA-Z0-9]{4,24}",
                from_script in any::<bool>(),
            ) {
                let mut script = Values::new();
                let mut file = Values::new();
                let mut environment = Values::new();
                let mut process = Values::new();

                if from_script {
                    script.insert(sec_name.clone(), secret_val.clone());
                } else {
                    environment.insert(sec_name.clone(), secret_val.clone());
                }
                process.insert(sec_name.clone(), secret_val.clone());
                // Non-secret file variables transitively referencing the secret (1-hop and 2-hop).
                file.insert("wrapper".into(), format!("Bearer {{{{{sec_name}}}}}"));
                file.insert("wrapper2".into(), "prefix-{{wrapper}}".into());
                file.insert("proc_wrapper".into(), format!("Bearer {{{{$env.{sec_name}}}}}"));
                // Secret-named File @var is plain text in the workspace, so NOT directly masked.
                file.insert("FILE_SECRET_TOKEN".into(), "not-secret-in-file".into());

                let vars = Variables::from_layers_with_overlay(
                    file,
                    script,
                    environment,
                    Some(PathBuf::from("env/prod.env")),
                    process,
                );

                // Direct inspection hides value.
                let direct = vars.inspect(&sec_name).unwrap();
                prop_assert!(direct.masked);
                prop_assert!(direct.value.is_none());

                // Process env inspection hides value.
                let proc_insp = vars.inspect_process_env(&sec_name).unwrap();
                prop_assert!(proc_insp.masked);
                prop_assert!(proc_insp.value.is_none());

                // Transitive wrappers (1-hop & 2-hop) via file @var also hide value.
                let wrapped = vars.inspect("wrapper").unwrap();
                prop_assert!(wrapped.masked);
                prop_assert!(wrapped.value.is_none());

                let wrapped2 = vars.inspect("wrapper2").unwrap();
                prop_assert!(wrapped2.masked);
                prop_assert!(wrapped2.value.is_none());

                let proc_wrapped = vars.inspect("proc_wrapper").unwrap();
                prop_assert!(proc_wrapped.masked);
                prop_assert!(proc_wrapped.value.is_none());

                // File @var with a secret-like name is NOT masked unless it references a real secret.
                let file_sec = vars.inspect("FILE_SECRET_TOKEN").unwrap();
                prop_assert!(!file_sec.masked);
                prop_assert_eq!(file_sec.value.as_deref(), Some("not-secret-in-file"));
            }

            #[test]
            fn secret_mask_removes_all_secrets_and_is_idempotent(
                secrets in prop::collection::vec("[a-zA-Z0-9_-]{4,16}", 1..6),
                prefix in "[a-z ]{0,12}",
                sep in "[ :/=]{1,4}",
                suffix in "[a-z ]{0,12}",
            ) {
                let mask = SecretMask::from_values(secrets.clone());
                let mut text = prefix;
                for secret in &secrets {
                    text.push_str(&sep);
                    text.push_str(secret);
                }
                text.push_str(&suffix);

                let once = mask.mask(&text);
                let twice = mask.mask(&once);
                prop_assert_eq!(&once, &twice);
                for secret in &secrets {
                    prop_assert!(!once.contains(secret.as_str()), "secret {secret:?} leaked in {once:?}");
                }
                let debug_repr = format!("{mask:?}");
                for secret in &secrets {
                    prop_assert!(!debug_repr.contains(secret.as_str()));
                }
            }
        }
    }

    #[test]
    fn mask_secrets_covers_url_encoded_copies() {
        let mask = |secret: &str, text: &str| mask_secrets(text, &[secret.to_owned()]);
        for encoded in [
            "pa ss/w&rd",
            "pa%20ss/w&rd",
            "pa%20ss%2Fw%26rd",
            "pa%20ss%2fw%26rd",
            "pa+ss%2Fw%26rd",
        ] {
            assert_eq!(
                mask("pa ss/w&rd", &format!("/s?k={encoded}&x=1")),
                "/s?k=***&x=1"
            );
        }
        assert_eq!(mask("kéy€", "a%20k%C3%A9y%E2%82%ACz é"), "a%20***z é");
        // A `%` in the secret may be sent as is or escaped.
        assert_eq!(mask("a%25 b", "x=a%25%20b"), "x=***");
        assert_eq!(mask("a%25 b", "x=a%2525%20b"), "x=***");
        // Unrelated or cut-off escapes are untouched.
        assert_eq!(mask("pa ss", "pa%21ss pa%2"), "pa%21ss pa%2");
    }

    proptest::proptest! {
        #[test]
        fn mask_secrets_removes_any_percent_encoding(
            secret in "[ -~é€🙂]{4,12}",
            encode in proptest::collection::vec(proptest::bool::ANY, 48),
        ) {
            let mut encoded = String::new();
            for (ch, encode) in secret.chars().zip(encode) {
                if encode || !ch.is_ascii() {
                    for byte in ch.to_string().bytes() {
                        encoded.push_str(&format!("%{byte:02X}"));
                    }
                } else {
                    encoded.push(ch);
                }
            }
            proptest::prop_assert_eq!(mask_secrets(&encoded, &[secret]), "***");
        }
    }

    #[test]
    fn secret_mask_debug_and_sensitive_header_matching() {
        let mut mask = SecretMask::from_values([
            "abc".into(),          // too short (<4), ignored
            "super-secret".into(), // contained in longer secret
            "super-secret-long".into(),
        ]);
        assert_eq!(mask.len(), 2);
        assert_eq!(
            mask.mask("Bearer super-secret-long and super-secret and abc"),
            "Bearer *** and *** and abc"
        );
        let debug = format!("{mask:?}");
        assert_eq!(debug, "SecretMask(2 entries)");
        assert!(!debug.contains("super-secret"));

        mask.merge(&SecretMask::from_values(["extra-token".into()]));
        assert_eq!(mask.len(), 3);
        assert_eq!(mask.mask("x=extra-token"), "x=***");

        for sensitive in [
            "Authorization",
            "authorization",
            "Proxy-Authorization",
            "Cookie",
            "Set-Cookie",
            "X-API-Key",
            "x-auth-token",
            "X-CSRF-Token",
        ] {
            assert!(is_sensitive_header(sensitive), "{sensitive}");
        }
        for benign in ["Content-Type", "Accept", "X-Request-Id", "X-Author", "ETag"] {
            assert!(!is_sensitive_header(benign), "{benign}");
        }
    }

    #[test]
    fn layer_labels_env_label_and_known_variables() {
        assert_eq!(VarLayer::Script.short_label(), "Session");
        assert_eq!(VarLayer::File.short_label(), "File @var");
        assert_eq!(
            VarLayer::Environment(PathBuf::from("env/dev.env")).short_label(),
            "env/dev.env"
        );
        assert_eq!(env_label(Path::new("env/dev.env")), "dev");
        assert_eq!(env_label(Path::new("")), "");

        assert!(known_variables("@a = 1\n", None).is_none());
        let mut layers = std::collections::BTreeSet::new();
        layers.insert("baseUrl".to_owned());
        let merged = known_variables("@token = abc\nGET {{baseUrl}}\n", Some(&layers)).unwrap();
        assert!(merged.contains("baseUrl"));
        assert!(merged.contains("token"));
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::{
        parse::{ProcessEnvRef, classify_process_env_ref},
        *,
    };

    #[kani::proof]
    #[kani::unwind(12)]
    fn is_masked_var_respects_layer_rules() {
        // Check all ASCII case permutations of "token" (5 bytes).
        let mut bytes = *b"token";
        for b in &mut bytes {
            if kani::any() {
                *b = b.to_ascii_uppercase();
            }
        }
        // SAFETY: Every byte is an ASCII letter.
        let name = unsafe { std::str::from_utf8_unchecked(&bytes) };

        assert!(is_secret_name(name));
        assert!(!is_masked_var(&VarLayer::File, name));
        assert!(is_masked_var(&VarLayer::Script, name));
        assert!(is_masked_var(&VarLayer::Environment(PathBuf::new()), name));
    }

    #[kani::proof]
    #[kani::unwind(4)]
    fn is_valid_name_ascii_rules() {
        let first: u8 = kani::any();
        kani::assume(first < 128);
        let single = [first];
        // SAFETY: `first < 128` is valid ASCII UTF-8.
        let name = unsafe { std::str::from_utf8_unchecked(&single) };

        let valid_first = first.is_ascii_alphabetic() || first == b'_';
        assert_eq!(is_valid_name(name), valid_first);
        assert!(!is_valid_name(""));

        let second: u8 = kani::any();
        kani::assume(second < 128);
        let pair = [b'a', second];
        // SAFETY: Both bytes are `< 128` (valid ASCII UTF-8).
        let pair_name = unsafe { std::str::from_utf8_unchecked(&pair) };
        let valid_second = second.is_ascii_alphanumeric() || matches!(second, b'_' | b'.' | b'-');
        assert_eq!(is_valid_name(pair_name), valid_second);
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn classify_process_env_ref_handles_incomplete_and_validates_name() {
        assert_eq!(classify_process_env_ref("$env"), ProcessEnvRef::Incomplete);
        assert_eq!(classify_process_env_ref("$env."), ProcessEnvRef::Incomplete);
        assert_eq!(
            classify_process_env_ref("plain"),
            ProcessEnvRef::NotProcessEnv
        );

        let first: u8 = kani::any();
        kani::assume(first < 128);
        let buf = [b'$', b'e', b'n', b'v', b'.', first];
        // SAFETY: Every byte is `< 128` (valid ASCII UTF-8).
        let expr = unsafe { std::str::from_utf8_unchecked(&buf) };

        let valid = first.is_ascii_alphabetic() || first == b'_';
        match classify_process_env_ref(expr) {
            ProcessEnvRef::Valid(name) => {
                assert!(valid);
                assert_eq!(name.as_bytes(), &[first]);
            }
            ProcessEnvRef::InvalidName(name) => {
                assert!(!valid);
                assert_eq!(name.as_bytes(), &[first]);
            }
            ProcessEnvRef::Incomplete | ProcessEnvRef::NotProcessEnv => {
                unreachable!("$env.<byte> must classify as Valid or InvalidName")
            }
        }
    }
}
