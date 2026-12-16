mod discover;
mod expand;
mod parse;

pub(crate) use discover::is_env_file_path;
pub use discover::{discover, known_names, known_names_with_overlay};
pub use parse::{
    file_variable_names_lossy, file_variables, file_variables_lossy, is_valid_name, parse_env,
};

use anyhow::Result;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub type Values = BTreeMap<String, String>;

/// Provenance layer indicating where a variable value was defined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VarLayer {
    /// Declared with `@name = value` inside the active `.http` file.
    File,
    /// Set by a script (`vars.set`) in the active session overlay. Inserted literally.
    Script,
    /// Loaded from a selected `env/<name>.env` file.
    Environment(PathBuf),
    /// Loaded from the workspace-root `.env.local` secret file.
    Local,
    /// Inherited from the operating system process environment.
    Process,
}

impl VarLayer {
    /// Returns `true` when values from this layer should be treated as secrets and masked in UI previews.
    pub fn is_secret(&self) -> bool {
        matches!(self, Self::Local)
    }
}

/// Returns `true` when `name` matches common secret variable naming patterns
/// (`*SECRET*`, `*TOKEN*`, `*KEY*`, `*PASS*`, `*AUTH*`, `*CREDENTIAL*`).
pub fn is_secret_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    ["SECRET", "TOKEN", "KEY", "PASS", "AUTH", "CREDENTIAL"]
        .iter()
        .any(|needle| upper.contains(needle))
}

/// Returns `true` when a variable from `layer` with `name` must be masked in UI previews:
/// all `.env.local` values and secret-named process/script variables.
pub fn is_masked_var(layer: &VarLayer, name: &str) -> bool {
    layer.is_secret()
        || (matches!(layer, VarLayer::Process | VarLayer::Script) && is_secret_name(name))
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
}

/// A resolved variable together with the layer that provided its winning value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedVar {
    pub value: String,
    pub layer: VarLayer,
}

#[derive(Clone, Debug)]
pub struct Variables {
    /// Non-script layers (`file @var → env/*.env → .env.local → process`) stored once without
    /// duplicating process env maps.
    base_entries: BTreeMap<String, ResolvedVar>,
    /// Session script overlay (`vars.set`), resolved between `file @var` and `env/*.env`.
    script_overlay: Values,
    local_secrets: Vec<String>,
    /// Secret-named process environment values (retained even if shadowed by a higher layer).
    process_secrets: Vec<String>,
}

impl Variables {
    pub fn load(root: &Path, selected: Option<&Path>, source: &str) -> Result<Self> {
        Self::load_with_overlay(root, selected, source, &Values::new())
    }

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
            discover::read_values(root, Path::new(".env.local"), true)?,
            discover::process_values(),
        ))
    }

    /// Best-effort variant of [`Self::load_with_overlay`] for editor hover inspection:
    /// skips incomplete `@var` declarations in `source` so typing doesn't break tooltips
    /// for all other valid variables.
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
            discover::read_values(root, Path::new(".env.local"), true)?,
            discover::process_values(),
        ))
    }

    /// Script overlay values active at the time these variables were constructed.
    pub fn script_overlay(&self) -> &Values {
        &self.script_overlay
    }

    #[cfg(test)]
    pub fn names(&self) -> std::collections::BTreeSet<String> {
        self.base_entries
            .keys()
            .chain(self.script_overlay.keys())
            .cloned()
            .collect()
    }

    #[cfg(test)]
    fn from_layers(file: Values, environment: Values, local: Values, process: Values) -> Self {
        Self::from_layers_with_overlay(
            file,
            Values::new(),
            environment,
            Some(PathBuf::from("env/default.env")),
            local,
            process,
        )
    }

    /// Construct layered variables with explicit precedence:
    /// `file @var → script overlay (literal) → env/*.env → .env.local → process`.
    pub fn from_layers_with_overlay(
        file: Values,
        script_overlay: Values,
        environment: Values,
        env_path: Option<PathBuf>,
        local: Values,
        process: Values,
    ) -> Self {
        let local_secrets: Vec<String> = local.values().cloned().collect();
        let mut process_secrets = Vec::new();
        let mut base_entries = BTreeMap::new();
        for (name, value) in process {
            if is_secret_name(&name) && value.chars().count() >= 4 {
                process_secrets.push(value.clone());
            }
            base_entries.insert(
                name,
                ResolvedVar {
                    value,
                    layer: VarLayer::Process,
                },
            );
        }
        for (name, value) in local {
            base_entries.insert(
                name,
                ResolvedVar {
                    value,
                    layer: VarLayer::Local,
                },
            );
        }
        let env_layer = VarLayer::Environment(env_path.unwrap_or_default());
        for (name, value) in environment {
            base_entries.insert(
                name,
                ResolvedVar {
                    value,
                    layer: env_layer.clone(),
                },
            );
        }
        for (name, value) in file {
            base_entries.insert(
                name,
                ResolvedVar {
                    value,
                    layer: VarLayer::File,
                },
            );
        }
        Self {
            base_entries,
            script_overlay,
            local_secrets,
            process_secrets,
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
    fn precedence_is_file_then_selected_then_local_then_process() {
        let vars = Variables::from_layers(
            values(&[("all", "file"), ("empty", "")]),
            values(&[("all", "env"), ("selected", "env")]),
            values(&[("all", "local"), ("selected", "local"), ("secret", "local")]),
            values(&[
                ("all", "process"),
                ("selected", "process"),
                ("secret", "process"),
                ("fallback", "process"),
                ("empty", "fallback"),
            ]),
        );
        assert_eq!(
            vars.interpolate("{{all}}/{{selected}}/{{secret}}/{{fallback}}/{{empty}}")
                .unwrap(),
            "file/env/local/process/"
        );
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
    fn discovery_and_loading_read_gitignored_files_fresh() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join(".gitignore"), "env/\n.env.local\n").unwrap();
        fs::write(dir.path().join("env/prod.env"), "base=http://prod\n").unwrap();
        fs::write(dir.path().join("env/dev.env"), "base=http://dev\n").unwrap();
        fs::write(dir.path().join(".env.local"), "token=secret\n").unwrap();
        assert_eq!(
            discover(dir.path()).unwrap(),
            [PathBuf::from("env/dev.env"), PathBuf::from("env/prod.env")]
        );
        let vars =
            Variables::load(dir.path(), Some(Path::new("env/dev.env")), "@path = users").unwrap();
        assert_eq!(
            vars.interpolate("{{base}}/{{path}}/{{token}}").unwrap(),
            "http://dev/users/secret"
        );
        fs::write(dir.path().join("env/dev.env"), "base=http://changed").unwrap();
        assert_eq!(
            Variables::load(dir.path(), Some(Path::new("env/dev.env")), "")
                .unwrap()
                .interpolate("{{base}}")
                .unwrap(),
            "http://changed"
        );
        assert!(Variables::load(dir.path(), Some(Path::new("env/missing.env")), "").is_err());
        assert!(Variables::load(dir.path(), Some(Path::new("../outside.env")), "").is_err());
    }

    #[test]
    fn known_names_match_load_including_empty_values() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "selected=\n").unwrap();
        fs::write(dir.path().join(".env.local"), "secret=local\n").unwrap();
        let source = "@file = value\nGET {{file}}\n";
        let loaded = Variables::load(dir.path(), Some(Path::new("env/dev.env")), source).unwrap();
        let known = known_names(dir.path(), Some(Path::new("env/dev.env")), source).unwrap();
        assert_eq!(known, loaded.names());
        assert!(known.contains("selected"));
        assert!(known.contains("file"));
        assert!(known.contains("secret"));
        assert!(known_names(dir.path(), Some(Path::new("../outside.env")), "").is_err());
    }

    #[test]
    fn bounds_expansion_and_nesting() {
        let mut entries = values(&[("big", &"x".repeat(MAX_EXPANSION_BYTES))]);
        entries.insert("twice".into(), "{{big}}{{big}}".into());
        for i in 0..=MAX_DEPTH {
            entries.insert(format!("v{i}"), format!("{{{{v{}}}}}", i + 1));
        }
        let vars = Variables::from_layers(entries, Values::new(), Values::new(), Values::new());
        assert!(vars.interpolate("{{twice}}").is_err());
        assert!(vars.interpolate("{{v0}}").is_err());
    }

    #[test]
    fn tracks_variable_layer_provenance_and_secret_flag() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(
            dir.path().join("env/dev.env"),
            "shared=from-env\nenv_only=1\n",
        )
        .unwrap();
        fs::write(
            dir.path().join(".env.local"),
            "shared=from-local\nsecret_key=s3cr3t\n",
        )
        .unwrap();
        let vars = Variables::load(
            dir.path(),
            Some(Path::new("env/dev.env")),
            "@shared = from-file\n@file_only = 2\n",
        )
        .unwrap();
        assert_eq!(vars.get("shared").unwrap().layer, VarLayer::File);
        assert_eq!(vars.get("file_only").unwrap().layer, VarLayer::File);
        assert_eq!(
            vars.get("env_only").unwrap().layer,
            VarLayer::Environment(PathBuf::from("env/dev.env"))
        );
        let secret = vars.get("secret_key").unwrap();
        assert_eq!(secret.layer, VarLayer::Local);
        assert!(secret.layer.is_secret());
        assert!(!vars.get("env_only").unwrap().layer.is_secret());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_secret_symlinks_outside_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret"), "token=secret").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret"), dir.path().join(".env.local"))
            .unwrap();
        let error = format!("{:#}", known_names(dir.path(), None, "").unwrap_err());
        assert!(!error.contains("secret"), "{error}");
        assert!(Variables::load(dir.path(), None, "").is_err());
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
            Values::new(),
            values(&[("secret", "do-not-exfiltrate")]),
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
                body: br#"{"payload":"{{secret}}"}"#.to_vec(),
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

        // Server-supplied `{{secret}}` must NEVER be expanded!
        assert_eq!(
            vars.interpolate_with_responses("{{wrapped}}", Path::new("users.http"), &responses)
                .unwrap(),
            "Bearer {{secret}}"
        );
    }

    #[test]
    fn bom_in_http_source_lossy_file_variables_and_case_insensitive_env_ext() {
        // Leading UTF-8 BOM does not break line-0 file variable parsing.
        let bom_source = "\u{feff}@base = https://api.test\n@token = abc\nGET {{base}}\n";
        let vars = file_variables(bom_source).unwrap();
        assert_eq!(
            vars.get("base").map(String::as_str),
            Some("https://api.test")
        );
        assert_eq!(vars.get("token").map(String::as_str), Some("abc"));

        // An incomplete `@foo` declaration fails strict `file_variables` (for sending)
        // while `file_variable_names_lossy` preserves all other valid names for highlighting.
        let typing = "\u{feff}@base = https://api.test\n@foo\n@token = abc\nGET {{base}}\n\n@in_body = nope\n";
        assert!(file_variables(typing).is_err());
        let lossy = file_variable_names_lossy(typing);
        assert!(lossy.contains("base"));
        assert!(lossy.contains("token"));
        assert!(!lossy.contains("foo"));
        assert!(!lossy.contains("in_body"));

        // Case-insensitive `.ENV` files are discovered and accepted as selected environments.
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/STAGING.ENV"), "base=https://staging\n").unwrap();
        let discovered = discover(dir.path()).unwrap();
        assert_eq!(discovered, [PathBuf::from("env/STAGING.ENV")]);
        let loaded = Variables::load(dir.path(), Some(Path::new("env/STAGING.ENV")), "").unwrap();
        assert_eq!(loaded.interpolate("{{base}}").unwrap(), "https://staging");
    }

    #[test]
    fn script_overlay_precedence_literal_non_expansion_and_secret_masking() {
        let vars = Variables::from_layers_with_overlay(
            values(&[("all", "file"), ("wrapped", "pre-{{scriptLiteral}}-post")]),
            values(&[
                ("all", "script"),
                ("fromScript", "script"),
                ("scriptLiteral", "{{localSecret}}"),
                ("api_token", "tok-from-script-999"),
                ("plain_id", "user-42"),
            ]),
            values(&[("all", "env"), ("fromScript", "env"), ("fromEnv", "env")]),
            Some(PathBuf::from("env/dev.env")),
            values(&[("localSecret", "super-local-secret"), ("tiny", "abc")]),
            values(&[
                ("PROC_KEY", "proc-secret-key"),
                ("USER", "ordinary-user"),
                ("USED_PROC", "accessed-proc-val"),
            ]),
        );

        assert_eq!(vars.get("all").unwrap().layer, VarLayer::File);
        assert_eq!(vars.get("fromScript").unwrap().layer, VarLayer::Script);
        assert_eq!(
            vars.interpolate("{{all}}/{{fromScript}}/{{fromEnv}}/{{wrapped}}")
                .unwrap(),
            "file/script/env/pre-{{localSecret}}-post"
        );

        let accessed = BTreeSet::from(["USED_PROC".to_owned()]);
        let extra = BTreeMap::from([("NEW_AUTH".to_owned(), "fresh-auth-value".to_owned())]);
        let secrets = vars.secret_mask_values(&accessed, &extra);
        assert!(secrets.contains(&"super-local-secret".to_owned()));
        assert!(secrets.contains(&"proc-secret-key".to_owned()));
        assert!(secrets.contains(&"accessed-proc-val".to_owned()));
        assert!(secrets.contains(&"tok-from-script-999".to_owned()));
        assert!(secrets.contains(&"fresh-auth-value".to_owned()));
        // Short (<4 chars), benign unaccessed process vars, and non-secret script vars are excluded.
        assert!(!secrets.contains(&"abc".to_owned()));
        assert!(!secrets.contains(&"ordinary-user".to_owned()));
        assert!(!secrets.contains(&"user-42".to_owned()));
        // Sorted longest-first.
        for pair in secrets.windows(2) {
            assert!(pair[0].len() >= pair[1].len());
        }
    }

    #[test]
    fn inspect_masks_direct_and_transitively_referenced_secrets() {
        let vars = Variables::from_layers_with_overlay(
            values(&[
                ("public_url", "https://{{host}}"),
                ("file_auth", "Bearer {{local_secret}}"),
                ("deep_chain", "{{mid}}"),
                ("mid", "prefix-{{PROC_TOKEN}}"),
                ("script_wrapped", "Bearer {{script_api_key}}"),
                ("partial_secret", "{{local_secret}} {{missing}}"),
                ("literal_script_ref", "{{plain_script}}"),
                ("local_override", "plain-file-value"),
            ]),
            values(&[
                ("script_api_key", "script-secret-xyz"),
                ("plain_script", "{{local_secret}}"),
            ]),
            values(&[("host", "api.test"), ("env_auth", "Token {{local_secret}}")]),
            Some(PathBuf::from("env/dev.env")),
            values(&[
                ("local_secret", "super-local-secret"),
                ("local_override", "shadowed-local-secret"),
            ]),
            values(&[("PROC_TOKEN", "proc-secret-123"), ("USER", "ordinary-user")]),
        );

        // Non-secret variables expand normally.
        let public = vars.inspect("public_url").unwrap();
        assert_eq!(public.value.as_deref(), Some("https://api.test"));
        assert_eq!(public.layer, VarLayer::File);
        assert!(public.expanded);
        assert!(!public.masked);

        let user = vars.inspect("USER").unwrap();
        assert_eq!(user.value.as_deref(), Some("ordinary-user"));
        assert!(!user.masked);

        // A file variable shadowing a .env.local name with a literal non-secret value is not masked.
        let overridden = vars.inspect("local_override").unwrap();
        assert_eq!(overridden.value.as_deref(), Some("plain-file-value"));
        assert_eq!(overridden.layer, VarLayer::File);
        assert!(!overridden.masked);

        // A non-secret script variable containing literal `{{local_secret}}` is never expanded,
        // so it does not leak any secret and stays unmasked.
        let literal_script = vars.inspect("literal_script_ref").unwrap();
        assert_eq!(literal_script.value.as_deref(), Some("{{local_secret}}"));
        assert!(!literal_script.masked);

        // Direct secrets are masked and never return plaintext values.
        for name in ["local_secret", "PROC_TOKEN", "script_api_key"] {
            let info = vars.inspect(name).unwrap();
            assert!(info.masked, "{name} should be masked");
            assert!(info.value.is_none(), "{name} must not expose value");
        }

        // File and environment variables that transitively expand any secret are masked too.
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
    }

    #[test]
    fn unsetting_script_overlay_falls_back_to_underlying_layers_without_false_process_access() {
        let vars = Variables::from_layers_with_overlay(
            values(&[("file_ref", "token={{token}} user={{USER}}")]),
            values(&[("token", "script-tok"), ("USER", "script-user")]),
            values(&[("token", "env-tok")]),
            Some(PathBuf::from("env/dev.env")),
            values(&[("local_only", "local-val")]),
            values(&[("USER", "os-user")]),
        );
        let responses = ResponseCache::default();

        // While USER is overridden in the live script overlay, reading USER must NOT mark
        // the underlying OS process variable as accessed.
        let active_overlay = values(&[("token", "script-tok"), ("USER", "script-user")]);
        let (val, layer, accessed) = vars
            .get_expanded_with_responses_and_overlay(
                "USER",
                Path::new("api.http"),
                &responses,
                Some(&active_overlay),
            )
            .unwrap()
            .unwrap();
        assert_eq!(val, "script-user");
        assert_eq!(layer, VarLayer::Script);
        assert!(accessed.is_empty());

        // After unsetting `token` and `USER` from the live overlay, both fall back to the
        // underlying environment and process layers immediately within the same send.
        let empty_overlay = Values::new();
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
        assert_eq!(expanded, "token=env-tok user=os-user");
        assert!(accessed.contains("USER"));
    }

    #[test]
    fn resolve_request_rejects_multipart_crlf_injection_and_duplicate_content_type() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut file_vars = Values::new();
        file_vars.insert("bad_name".into(), "x.txt\r\nEvil: 1".into());
        let vars = Variables::from_layers(file_vars, Values::new(), Values::new(), Values::new());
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
            .resolve_request_with_body_tracking(req_crlf, root, Path::new("api.http"), &responses)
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
            .resolve_request_with_body_tracking(req_dup_ct, root, Path::new("api.http"), &responses)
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

        // Also reject roots inside .git or .posterman.
        assert!(discover(&root.join(".git")).is_err());
    }
}
