use crate::{
    fs_safe,
    parser::Request,
    response_ref::{ResponseCache, ResponseRef},
};
use anyhow::{Context, Result, bail};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
};

pub type Values = BTreeMap<String, String>;
const MAX_FILE_BYTES: u64 = fs_safe::MAX_TEXT_FILE_BYTES;
const MAX_EXPANSION_BYTES: usize = 8 * 1024 * 1024;
const MAX_DEPTH: usize = 32;

/// Provenance layer indicating where a variable value was defined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VarLayer {
    /// Declared with `@name = value` inside the active `.http` file.
    File,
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

/// A resolved variable together with the layer that provided its winning value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedVar {
    pub value: String,
    pub layer: VarLayer,
}

/// Environment discovery is independent of explorer ignores: secret files may
/// be gitignored and still be intentionally selected. Paths remain relative.
pub fn discover(root: &Path) -> Result<Vec<PathBuf>> {
    let directory = root.join("env");
    match fs::symlink_metadata(&directory) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).context("Could not inspect env folder"),
        Ok(_) => {}
    }
    let canonical_root = root
        .canonicalize()
        .context("Workspace folder is no longer available")?;
    let canonical = directory
        .canonicalize()
        .context("Could not open env folder")?;
    if !canonical.starts_with(&canonical_root) || !canonical.is_dir() {
        bail!("env must be a folder inside the workspace");
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(directory).context("Could not read env folder")? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry
                .path()
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("env"))
        {
            paths.push(Path::new("env").join(entry.file_name()));
        }
    }
    paths.sort();
    Ok(paths)
}

fn read_env_source(root: &Path, relative: &Path, optional: bool) -> Result<Option<String>> {
    let path = root.join(relative);
    let metadata = match fs::symlink_metadata(&path) {
        Err(error) if optional && error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) => {
            return Err(error).with_context(|| format!("Could not read {}", relative.display()));
        }
        Ok(metadata) => metadata,
    };
    if metadata.len() > MAX_FILE_BYTES {
        bail!(
            "{} exceeds the 8 MiB environment file limit",
            relative.display()
        );
    }
    let canonical = fs_safe::resolve_existing_in_workspace(root, relative)?;
    let source = fs_safe::read_utf8_bounded(
        &canonical,
        MAX_FILE_BYTES,
        &relative.display().to_string(),
        "8 MiB environment file limit",
    )?;
    Ok(Some(source))
}

fn read_values(root: &Path, relative: &Path, optional: bool) -> Result<Values> {
    let Some(source) = read_env_source(root, relative, optional)? else {
        return Ok(Values::new());
    };
    parse_env(&source).with_context(|| format!("Invalid {}", relative.display()))
}

fn read_names(
    root: &Path,
    relative: &Path,
    optional: bool,
    out: &mut BTreeSet<String>,
) -> Result<()> {
    let Some(source) = read_env_source(root, relative, optional)? else {
        return Ok(());
    };
    parse_env_names(&source, out).with_context(|| format!("Invalid {}", relative.display()))
}

fn parse_env_entries<F>(source: &str, mut on_entry: F) -> Result<()>
where
    F: FnMut(&str, &str),
{
    for (i, line) in source.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        // Require whitespace so `export_token=x` stays a normal name. File-level
        // `@` declarations do not go through this path.
        let line = line
            .strip_prefix("export")
            .filter(|rest| rest.starts_with(char::is_whitespace))
            .map(str::trim_start)
            .unwrap_or(line);
        let (name, value) = assignment_slices(line, i + 1, true)?;
        on_entry(name, value);
    }
    Ok(())
}

pub fn parse_env(source: &str) -> Result<Values> {
    let mut values = Values::new();
    parse_env_entries(source, |name, value| {
        values.insert(name.into(), value.into());
    })?;
    Ok(values)
}

fn parse_env_names(source: &str, out: &mut BTreeSet<String>) -> Result<()> {
    parse_env_entries(source, |name, _value| {
        if !out.contains(name) {
            out.insert(name.to_owned());
        }
    })
}

fn assignment_slices(line: &str, number: usize, unquote: bool) -> Result<(&str, &str)> {
    let Some((name, value)) = line.split_once('=') else {
        bail!("Line {number}: expected NAME=value");
    };
    let name = name.trim();
    if !is_valid_name(name) {
        bail!("Line {number}: invalid variable name");
    }
    let value = value.trim();
    let value = if unquote
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        if value.len() < 2 {
            bail!("Line {number}: unclosed quoted value");
        }
        &value[1..value.len() - 1]
    } else if unquote && value.starts_with(['"', '\'']) {
        bail!("Line {number}: unclosed quoted value");
    } else {
        value
    };
    if value.contains('\0') {
        bail!("Line {number}: values cannot contain NUL bytes");
    }
    Ok((name, value))
}

pub fn is_valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|ch| ch.is_alphabetic() || ch == '_')
        && chars.all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '.' | '-'))
}

fn scan_file_variables<F>(source: &str, strict: bool, mut on_entry: F) -> Result<()>
where
    F: FnMut(&str, &str),
{
    enum State {
        Preamble,
        Headers,
        Body,
    }
    let mut state = State::Preamble;
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    for (i, line) in source.lines().enumerate() {
        let line = line.trim();
        if line.starts_with("###") {
            state = State::Preamble;
            continue;
        }
        match state {
            State::Preamble => {
                if let Some(declaration) = line.strip_prefix('@') {
                    match assignment_slices(declaration, i + 1, false) {
                        Ok((name, value)) => on_entry(name, value),
                        Err(err) if strict => {
                            return Err(err).context("Invalid file variable declaration");
                        }
                        Err(_) => {}
                    }
                } else if !line.is_empty() && !line.starts_with('#') && !line.starts_with("//") {
                    state = State::Headers;
                }
            }
            State::Headers if line.is_empty() => state = State::Body,
            _ => {}
        }
    }
    Ok(())
}

/// File-level declarations may appear in any block's preamble, not in headers
/// or body. All declarations share one scope; later duplicates win.
pub fn file_variables(source: &str) -> Result<Values> {
    let mut values = Values::new();
    scan_file_variables(source, true, |name, value| {
        values.insert(name.into(), value.into());
    })?;
    Ok(values)
}

/// Best-effort collection of valid file-level `@var = value` variable names for
/// editor syntax highlighting. Incomplete or malformed `@...` lines are skipped
/// instead of dropping all valid declarations in the file while typing.
pub fn file_variable_names_lossy(source: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let _ = scan_file_variables(source, false, |name, _value| {
        if !names.contains(name) {
            names.insert(name.to_owned());
        }
    });
    names
}

fn process_values() -> Values {
    std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect()
}

fn extend_process_names(out: &mut BTreeSet<String>) {
    for (name, value) in std::env::vars_os() {
        if value.to_str().is_some()
            && let Ok(name) = name.into_string()
        {
            out.insert(name);
        }
    }
}

pub(crate) fn is_env_file_path(path: &Path) -> bool {
    path.parent()
        .is_some_and(|parent| parent.as_os_str().eq_ignore_ascii_case("env"))
        && path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("env"))
}

fn check_selected_path(selected: &Path) -> Result<()> {
    if !is_env_file_path(selected) {
        bail!("Invalid environment path");
    }
    Ok(())
}

fn selected_values(root: &Path, selected: Option<&Path>) -> Result<Values> {
    let Some(selected) = selected else {
        return Ok(Values::new());
    };
    check_selected_path(selected)?;
    read_values(root, selected, false)
}

/// Names visible to interpolation, using the same layers and path checks as
/// [`Variables::load`]. An empty value still counts. File variables come from
/// `source`; pass an empty source for the disk and process layers only.
pub fn known_names(root: &Path, selected: Option<&Path>, source: &str) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    extend_process_names(&mut names);
    read_names(root, Path::new(".env.local"), true, &mut names)?;
    if let Some(selected) = selected {
        check_selected_path(selected)?;
        read_names(root, selected, false, &mut names)?;
    }
    scan_file_variables(source, true, |name, _value| {
        if !names.contains(name) {
            names.insert(name.to_owned());
        }
    })?;
    Ok(names)
}

pub struct Variables {
    entries: BTreeMap<String, ResolvedVar>,
}

impl Variables {
    pub fn load(root: &Path, selected: Option<&Path>, source: &str) -> Result<Self> {
        Ok(Self::from_layers_with_env_path(
            file_variables(source)?,
            selected_values(root, selected)?,
            selected.map(Path::to_path_buf),
            read_values(root, Path::new(".env.local"), true)?,
            process_values(),
        ))
    }

    pub fn get(&self, name: &str) -> Option<&ResolvedVar> {
        self.entries.get(name)
    }

    pub fn entries(&self) -> &BTreeMap<String, ResolvedVar> {
        &self.entries
    }

    #[cfg(test)]
    pub fn names(&self) -> BTreeSet<String> {
        self.entries.keys().cloned().collect()
    }

    #[cfg(test)]
    fn from_layers(file: Values, environment: Values, local: Values, process: Values) -> Self {
        Self::from_layers_with_env_path(
            file,
            environment,
            Some(PathBuf::from("env/default.env")),
            local,
            process,
        )
    }

    fn from_layers_with_env_path(
        file: Values,
        environment: Values,
        env_path: Option<PathBuf>,
        local: Values,
        process: Values,
    ) -> Self {
        let mut entries = BTreeMap::new();
        for (name, value) in process {
            entries.insert(
                name,
                ResolvedVar {
                    value,
                    layer: VarLayer::Process,
                },
            );
        }
        for (name, value) in local {
            entries.insert(
                name,
                ResolvedVar {
                    value,
                    layer: VarLayer::Local,
                },
            );
        }
        let env_layer = VarLayer::Environment(env_path.unwrap_or_default());
        for (name, value) in environment {
            entries.insert(
                name,
                ResolvedVar {
                    value,
                    layer: env_layer.clone(),
                },
            );
        }
        for (name, value) in file {
            entries.insert(
                name,
                ResolvedVar {
                    value,
                    layer: VarLayer::File,
                },
            );
        }
        Self { entries }
    }

    pub fn interpolate(&self, text: &str) -> Result<String> {
        self.expand(
            text,
            &mut Vec::new(),
            &mut Values::new(),
            None,
            &mut HashMap::new(),
        )
    }

    pub fn interpolate_with_responses(
        &self,
        text: &str,
        current_file: &Path,
        responses: &ResponseCache,
    ) -> Result<String> {
        self.expand(
            text,
            &mut Vec::new(),
            &mut Values::new(),
            Some((current_file, responses)),
            &mut HashMap::new(),
        )
    }

    fn expand(
        &self,
        text: &str,
        stack: &mut Vec<String>,
        cache: &mut Values,
        response_ctx: Option<(&Path, &ResponseCache)>,
        json_cache: &mut HashMap<(PathBuf, String), serde_json::Value>,
    ) -> Result<String> {
        let mut output = String::new();
        let mut rest = text;
        while let Some(start) = rest.find("{{") {
            push_bounded(&mut output, &rest[..start])?;
            let placeholder = &rest[start + 2..];
            let Some(end) = placeholder.find("}}") else {
                bail!("Unclosed variable placeholder");
            };
            let name = placeholder[..end].trim();
            if let Some(reference) = ResponseRef::parse(name)? {
                let value = match response_ctx {
                    Some((current_file, responses)) => {
                        let target_file = reference.target_file(current_file);
                        let Some(cached) = responses.get(target_file, &reference.request_id) else {
                            bail!(
                                "Request {} has not been run yet",
                                reference.display_target(current_file)
                            );
                        };
                        reference.extract_with_json_cache(cached, target_file, json_cache)?
                    }
                    None => {
                        bail!("Request '{}' has not been run yet", reference.request_id);
                    }
                };
                // Extracted response values are inserted literally and never re-expanded.
                push_bounded(&mut output, &value)?;
                rest = &placeholder[end + 2..];
                continue;
            }
            if !is_valid_name(name) {
                bail!("Invalid variable placeholder name");
            }
            if stack.iter().any(|item| item == name) {
                bail!(
                    "Cyclic variable reference: {} -> {name}",
                    stack.join(" -> ")
                );
            }
            if stack.len() >= MAX_DEPTH {
                bail!("Variable nesting exceeds {MAX_DEPTH} levels");
            }
            if !cache.contains_key(name) {
                let value = self
                    .entries
                    .get(name)
                    .map(|entry| entry.value.as_str())
                    .with_context(|| format!("Undefined variable: {name}"))?;
                stack.push(name.into());
                let expanded = self.expand(value, stack, cache, response_ctx, json_cache)?;
                stack.pop();
                cache.insert(name.into(), expanded);
            }
            push_bounded(&mut output, &cache[name])?;
            rest = &placeholder[end + 2..];
        }
        push_bounded(&mut output, rest)?;
        Ok(output)
    }

    pub fn resolve_request(&self, request: Request) -> Result<Request> {
        self.resolve_request_inner(request, None)
    }

    pub fn resolve_request_with_responses(
        &self,
        request: Request,
        current_file: &Path,
        responses: &ResponseCache,
    ) -> Result<Request> {
        self.resolve_request_inner(request, Some((current_file, responses)))
    }

    fn resolve_request_inner(
        &self,
        request: Request,
        response_ctx: Option<(&Path, &ResponseCache)>,
    ) -> Result<Request> {
        let mut stack = Vec::new();
        let mut cache = Values::new();
        let mut json_cache = HashMap::new();
        let mut interpolate = |text: &str| {
            stack.clear();
            self.expand(text, &mut stack, &mut cache, response_ctx, &mut json_cache)
        };
        let method = interpolate(&request.method).context("Could not resolve request method")?;
        let url = interpolate(&request.url).context("Could not resolve request URL")?;
        let mut headers = Vec::with_capacity(request.headers.len());
        for (name, value) in &request.headers {
            let resolved_name = interpolate(name).context("Could not resolve header name")?;
            let resolved_value = interpolate(value).context("Could not resolve header value")?;
            headers.push((resolved_name, resolved_value));
        }
        let body = request
            .body
            .as_deref()
            .map(|body| interpolate(body).context("Could not resolve request body"))
            .transpose()?;
        Ok(Request {
            method,
            url,
            version: request.version,
            headers,
            body,
        })
    }
}

fn push_bounded(output: &mut String, text: &str) -> Result<()> {
    if output.len().saturating_add(text.len()) > MAX_EXPANSION_BYTES {
        bail!("Expanded value exceeds the 8 MiB limit");
    }
    output.push_str(text);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
