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

/// Environment discovery is independent of explorer ignores: secret files may
/// be gitignored and still be intentionally selected. Paths remain relative.
pub fn discover(root: &Path) -> Result<Vec<PathBuf>> {
    let canonical_root = fs_safe::canonical_safe_root(root)?;
    let directory = canonical_root.join("env");
    let metadata = match fs::symlink_metadata(&directory) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).context("Could not inspect env folder"),
        Ok(metadata) => metadata,
    };
    if metadata.file_type().is_symlink() {
        bail!("env cannot be opened through a symlink");
    }
    if !metadata.is_dir() {
        bail!("env must be a folder inside the workspace");
    }
    let canonical = directory
        .canonicalize()
        .context("Could not open env folder")?;
    fs_safe::check_root_safe(&canonical)?;
    if !canonical.starts_with(&canonical_root) {
        bail!("env must be a folder inside the workspace");
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(&canonical).context("Could not read env folder")? {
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
    let display = relative.display().to_string();
    if optional {
        fs_safe::read_workspace_utf8_optional(
            root,
            relative,
            MAX_FILE_BYTES,
            &display,
            "8 MiB environment file limit",
        )
    } else {
        fs_safe::read_workspace_utf8_bounded(
            root,
            relative,
            MAX_FILE_BYTES,
            &display,
            "8 MiB environment file limit",
        )
        .map(Some)
    }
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
    for (i, line) in crate::strip_utf8_bom(source).lines().enumerate() {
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
    for line in crate::parser::scan_http_lines(source) {
        if line.kind == crate::parser::HttpLineKind::PreambleVariable
            && let Some(declaration) = line.text.trim().strip_prefix('@')
        {
            match assignment_slices(declaration, line.line_number, false) {
                Ok((name, value)) => on_entry(name, value),
                Err(err) if strict => {
                    return Err(err).context("Invalid file variable declaration");
                }
                Err(_) => {}
            }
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

/// Best-effort collection of valid file-level `@var = value` declarations for
/// editor hover inspection. Incomplete or malformed `@...` lines are skipped
/// instead of dropping all valid declarations in the file while typing.
pub fn file_variables_lossy(source: &str) -> Values {
    let mut values = Values::new();
    let _ = scan_file_variables(source, false, |name, value| {
        values.insert(name.into(), value.into());
    });
    values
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
    let in_env_dir = path.parent().is_some_and(|parent| {
        #[cfg(any(windows, target_os = "macos"))]
        {
            parent.as_os_str().eq_ignore_ascii_case("env")
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            parent == Path::new("env")
        }
    });
    in_env_dir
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
    known_names_with_overlay(root, selected, source, std::iter::empty())
}

/// Like [`known_names`], additionally including session script overlay keys.
pub fn known_names_with_overlay<'a>(
    root: &Path,
    selected: Option<&Path>,
    source: &str,
    overlay_names: impl IntoIterator<Item = &'a str>,
) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    extend_process_names(&mut names);
    read_names(root, Path::new(".env.local"), true, &mut names)?;
    if let Some(selected) = selected {
        check_selected_path(selected)?;
        read_names(root, selected, false, &mut names)?;
    }
    for name in overlay_names {
        if !names.contains(name) {
            names.insert(name.to_owned());
        }
    }
    scan_file_variables(source, true, |name, _value| {
        if !names.contains(name) {
            names.insert(name.to_owned());
        }
    })?;
    Ok(names)
}

#[derive(Default)]
struct ExpandState<'a> {
    stack: Vec<String>,
    cache: Values,
    response_ctx: Option<(&'a Path, &'a ResponseCache)>,
    json_cache: HashMap<(PathBuf, String), serde_json::Value>,
    accessed_process: Option<&'a mut BTreeSet<String>>,
    script_overlay: Option<&'a Values>,
    touched_secret: Option<&'a mut bool>,
}

#[derive(Clone, Debug)]
pub struct Variables {
    entries: BTreeMap<String, ResolvedVar>,
    /// Non-script layers (`file @var → env/*.env → .env.local → process`) kept separately so
    /// unsetting a script overlay variable during a send falls back to underlying values.
    base_entries: BTreeMap<String, ResolvedVar>,
    local_secrets: Vec<String>,
    process_entries: Values,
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
            selected_values(root, selected)?,
            selected.map(Path::to_path_buf),
            read_values(root, Path::new(".env.local"), true)?,
            process_values(),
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
        let process_entries = process.clone();
        let mut base_entries = BTreeMap::new();
        for (name, value) in process {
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
        let mut entries = base_entries.clone();
        for (name, value) in script_overlay {
            entries.insert(
                name,
                ResolvedVar {
                    value,
                    layer: VarLayer::Script,
                },
            );
        }
        for (name, value) in file {
            let resolved = ResolvedVar {
                value,
                layer: VarLayer::File,
            };
            base_entries.insert(name.clone(), resolved.clone());
            entries.insert(name, resolved);
        }
        Self {
            entries,
            base_entries,
            local_secrets,
            process_entries,
        }
    }

    /// Resolve the winning raw value and layer for `name`, honoring precedence:
    /// `file @var → script overlay (literal) → env/*.env → .env.local → process`.
    ///
    /// When `script_overlay` is `Some(overlay)`, it is authoritative for `VarLayer::Script`:
    /// keys removed from `overlay` fall back to any underlying `env/*.env`, `.env.local`, or
    /// process entry in `base_entries`.
    fn resolve_raw_layer<'a>(
        &'a self,
        name: &str,
        script_overlay: Option<&'a Values>,
    ) -> Option<(&'a str, VarLayer)> {
        let Some(overlay) = script_overlay else {
            return self
                .entries
                .get(name)
                .map(|entry| (entry.value.as_str(), entry.layer.clone()));
        };
        let base = self.base_entries.get(name);
        if let Some(entry) = base
            && entry.layer == VarLayer::File
        {
            return Some((entry.value.as_str(), VarLayer::File));
        }
        if let Some(value) = overlay.get(name) {
            return Some((value.as_str(), VarLayer::Script));
        }
        base.map(|entry| (entry.value.as_str(), entry.layer.clone()))
    }

    /// Collect secret values (>= 4 chars, deduplicated, sorted longest-first) for
    /// best-effort log masking:
    /// - all values from `.env.local`,
    /// - process env values whose key was accessed or matches [`is_secret_name`], and
    /// - script overlay values (initial or newly set) whose key matches [`is_secret_name`].
    pub fn secret_mask_values(
        &self,
        accessed_process_names: &BTreeSet<String>,
        extra_script_vars: &BTreeMap<String, String>,
    ) -> Vec<String> {
        let mut secrets = BTreeSet::new();
        let mut push = |value: &str| {
            if value.chars().count() >= 4 {
                secrets.insert(value.to_owned());
            }
        };
        for value in &self.local_secrets {
            push(value);
        }
        for (name, value) in &self.process_entries {
            if accessed_process_names.contains(name) || is_secret_name(name) {
                push(value);
            }
        }
        for (name, resolved) in &self.entries {
            if resolved.layer == VarLayer::Script && is_secret_name(name) {
                push(&resolved.value);
            }
        }
        for (name, value) in extra_script_vars {
            if is_secret_name(name) {
                push(value);
            }
        }
        let mut list: Vec<String> = secrets.into_iter().collect();
        list.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        list
    }

    pub fn interpolate(&self, text: &str) -> Result<String> {
        let mut state = ExpandState::default();
        self.expand(text, &mut state)
    }

    pub fn interpolate_with_responses(
        &self,
        text: &str,
        current_file: &Path,
        responses: &ResponseCache,
    ) -> Result<String> {
        let mut state = ExpandState {
            response_ctx: Some((current_file, responses)),
            ..ExpandState::default()
        };
        self.expand(text, &mut state)
    }

    /// Resolve a single variable for UI hover inspection, tracking transitive secret
    /// dependencies across nested `{{...}}` placeholders.
    pub fn inspect(&self, name: &str) -> Option<VarInspection> {
        let entry = self.entries.get(name)?;
        if is_masked_var(&entry.layer, name) {
            return Some(VarInspection {
                value: None,
                layer: entry.layer.clone(),
                expanded: false,
                masked: true,
            });
        }
        if entry.layer == VarLayer::Script {
            return Some(VarInspection {
                value: Some(entry.value.clone()),
                layer: entry.layer.clone(),
                expanded: true,
                masked: false,
            });
        }
        let mut touched_secret = false;
        let mut state = ExpandState {
            stack: vec![name.to_owned()],
            touched_secret: Some(&mut touched_secret),
            ..ExpandState::default()
        };
        let expanded = self.expand(&entry.value, &mut state);
        if touched_secret {
            return Some(VarInspection {
                value: None,
                layer: entry.layer.clone(),
                expanded: expanded.is_ok(),
                masked: true,
            });
        }
        let (value, is_expanded) = match expanded {
            Ok(value) => (value, true),
            Err(_) => (entry.value.clone(), false),
        };
        Some(VarInspection {
            value: Some(value),
            layer: entry.layer.clone(),
            expanded: is_expanded,
            masked: false,
        })
    }

    /// Resolve a single variable by name (expanding nested `{{...}}` and `# @name` response
    /// references except for literal `VarLayer::Script` values). Returns `Ok(None)` when
    /// undefined, or `Ok(Some((expanded_value, layer, accessed_process_vars)))`.
    pub fn get_expanded_with_responses(
        &self,
        name: &str,
        current_file: &Path,
        responses: &ResponseCache,
    ) -> Result<Option<(String, VarLayer, BTreeSet<String>)>> {
        self.get_expanded_with_responses_and_overlay(name, current_file, responses, None)
    }

    /// Like [`Self::get_expanded_with_responses`], but expands against a live script overlay.
    ///
    /// `script_overlay` is authoritative for `VarLayer::Script` entries: values present in the
    /// overlay win over the send-start snapshot (except when a file `@var` shadows the name),
    /// and script entries missing from the overlay are treated as unset for this send.
    pub fn get_expanded_with_responses_and_overlay(
        &self,
        name: &str,
        current_file: &Path,
        responses: &ResponseCache,
        script_overlay: Option<&Values>,
    ) -> Result<Option<(String, VarLayer, BTreeSet<String>)>> {
        let Some((raw_value, layer)) = self.resolve_raw_layer(name, script_overlay) else {
            return Ok(None);
        };
        let mut accessed_process = BTreeSet::new();
        if layer == VarLayer::Process {
            accessed_process.insert(name.to_owned());
        }
        if layer == VarLayer::Script {
            return Ok(Some((raw_value.to_owned(), layer, accessed_process)));
        }
        let mut state = ExpandState {
            stack: vec![name.to_owned()],
            response_ctx: Some((current_file, responses)),
            accessed_process: Some(&mut accessed_process),
            script_overlay,
            ..ExpandState::default()
        };
        let expanded = self.expand(raw_value, &mut state)?;
        Ok(Some((expanded, layer, accessed_process)))
    }

    fn expand(&self, text: &str, state: &mut ExpandState<'_>) -> Result<String> {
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
                let value = match state.response_ctx {
                    Some((current_file, responses)) => {
                        let target_file = reference.target_file(current_file);
                        let Some(cached) = responses.get(target_file, &reference.request_id) else {
                            bail!(
                                "Request {} has not been run yet",
                                reference.display_target(current_file)
                            );
                        };
                        reference.extract_with_json_cache(
                            cached,
                            target_file,
                            &mut state.json_cache,
                        )?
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
            if state.stack.iter().any(|item| item == name) {
                bail!(
                    "Cyclic variable reference: {} -> {name}",
                    state.stack.join(" -> ")
                );
            }
            if state.stack.len() >= MAX_DEPTH {
                bail!("Variable nesting exceeds {MAX_DEPTH} levels");
            }
            if !state.cache.contains_key(name) {
                let Some((raw_value, layer)) = self.resolve_raw_layer(name, state.script_overlay)
                else {
                    bail!("Undefined variable: {name}");
                };
                if layer == VarLayer::Process
                    && let Some(set) = state.accessed_process.as_deref_mut()
                {
                    set.insert(name.to_owned());
                }
                if let Some(secret_flag) = state.touched_secret.as_deref_mut()
                    && is_masked_var(&layer, name)
                {
                    *secret_flag = true;
                }
                let expanded = if layer == VarLayer::Script {
                    // Script-set variables are inserted literally and never re-expanded.
                    raw_value.to_owned()
                } else {
                    state.stack.push(name.into());
                    let value = self.expand(raw_value, state)?;
                    state.stack.pop();
                    value
                };
                state.cache.insert(name.into(), expanded);
            }
            push_bounded(&mut output, &state.cache[name])?;
            rest = &placeholder[end + 2..];
        }
        push_bounded(&mut output, rest)?;
        Ok(output)
    }

    pub fn resolve_request(&self, request: Request) -> Result<Request> {
        Ok(self.resolve_request_inner(request, None)?.0)
    }

    pub fn resolve_request_with_responses(
        &self,
        request: Request,
        current_file: &Path,
        responses: &ResponseCache,
    ) -> Result<Request> {
        Ok(self
            .resolve_request_inner(request, Some((current_file, responses)))?
            .0)
    }

    /// Resolve a request and also return the set of process environment variable names
    /// touched during resolution (for best-effort secret masking in script logs).
    pub fn resolve_request_with_responses_tracking(
        &self,
        request: Request,
        current_file: &Path,
        responses: &ResponseCache,
    ) -> Result<(Request, BTreeSet<String>)> {
        self.resolve_request_inner(request, Some((current_file, responses)))
    }

    /// Resolve a request, parsing any `< path` / `<@ path` file references and multipart
    /// structure *before* variable interpolation so variable values cannot inject file
    /// directives or spoof multipart boundaries.
    pub fn resolve_request_with_body_tracking(
        &self,
        request: Request,
        workspace_root: &Path,
        current_file: &Path,
        responses: &ResponseCache,
    ) -> Result<(Request, crate::body::PreparedBody, BTreeSet<String>)> {
        self.resolve_request_core(
            request,
            Some((current_file, responses)),
            Some(workspace_root),
        )
    }

    fn resolve_request_inner(
        &self,
        request: Request,
        response_ctx: Option<(&Path, &ResponseCache)>,
    ) -> Result<(Request, BTreeSet<String>)> {
        let (resolved, _, accessed_process) =
            self.resolve_request_core(request, response_ctx, None)?;
        Ok((resolved, accessed_process))
    }

    fn resolve_request_core(
        &self,
        request: Request,
        response_ctx: Option<(&Path, &ResponseCache)>,
        body_workspace_root: Option<&Path>,
    ) -> Result<(Request, crate::body::PreparedBody, BTreeSet<String>)> {
        use crate::body::{
            self, FileDirectiveKind, MultipartPartContent, PreparedBody, PreparedMultipartPart,
            PreparedPartContent,
        };

        let mut accessed_process = BTreeSet::new();
        let mut state = ExpandState {
            response_ctx,
            accessed_process: Some(&mut accessed_process),
            ..ExpandState::default()
        };
        let mut interpolate = |text: &str| {
            state.stack.clear();
            self.expand(text, &mut state)
        };
        let method = interpolate(&request.method).context("Could not resolve request method")?;
        let url = interpolate(&request.url).context("Could not resolve request URL")?;
        let mut headers = Vec::with_capacity(request.headers.len());
        for (name, value) in &request.headers {
            let resolved_name = interpolate(name).context("Could not resolve header name")?;
            let resolved_value = interpolate(value).context("Could not resolve header value")?;
            headers.push((resolved_name, resolved_value));
        }

        let body_ctx = body_workspace_root.zip(response_ctx.map(|(file, _)| file));
        let (body, prepared_body) = if let Some((workspace_root, current_file)) = body_ctx
            && let Some(boundary) = body::extract_multipart_boundary(&headers)
            && let Some(raw_body) = request.body.as_deref()
        {
            let content_type_count = headers
                .iter()
                .filter(|(name, _)| name.trim().eq_ignore_ascii_case("content-type"))
                .count();
            if content_type_count > 1 {
                bail!(
                    "Multipart request has multiple Content-Type headers; keep a single Content-Type with boundary '{boundary}'"
                );
            }
            let parsed_parts = body::parse_multipart_body(raw_body, &boundary)?;
            let mut prepared_parts = Vec::with_capacity(parsed_parts.len());
            for part in parsed_parts {
                let mut part_headers = Vec::with_capacity(part.headers.len());
                for (h_name, h_val) in &part.headers {
                    let resolved_name =
                        interpolate(h_name).context("Could not resolve multipart part header")?;
                    let resolved_val =
                        interpolate(h_val).context("Could not resolve multipart part header")?;
                    body::validate_multipart_part_header(&resolved_name, &resolved_val)?;
                    part_headers.push((resolved_name, resolved_val));
                }
                let content = match part.content {
                    MultipartPartContent::Text(text) => PreparedPartContent::Text(
                        interpolate(&text).context("Could not resolve multipart part body")?,
                    ),
                    MultipartPartContent::BinaryFile(path) => PreparedPartContent::BinaryFile(
                        interpolate(&path).context("Could not resolve multipart file path")?,
                    ),
                    MultipartPartContent::TemplateFile(path) => {
                        let resolved_path =
                            interpolate(&path).context("Could not resolve multipart file path")?;
                        let template =
                            body::read_template_file(workspace_root, current_file, &resolved_path)?;
                        let expanded = interpolate(&template)
                            .context("Could not resolve multipart template file")?;
                        PreparedPartContent::Text(expanded)
                    }
                };
                prepared_parts.push(PreparedMultipartPart {
                    headers: part_headers,
                    content,
                });
            }
            (
                None,
                PreparedBody::Multipart {
                    boundary,
                    parts: prepared_parts,
                },
            )
        } else if let Some((workspace_root, current_file)) = body_ctx
            && let Some(raw_body) = request.body.as_deref()
            && let Some(directive) = body::parse_whole_body_file_directive(raw_body)
        {
            let resolved_path =
                interpolate(directive.path).context("Could not resolve file reference path")?;
            match directive.kind {
                FileDirectiveKind::Binary => (
                    None,
                    PreparedBody::BinaryFile {
                        path: resolved_path,
                    },
                ),
                FileDirectiveKind::Template => {
                    let template =
                        body::read_template_file(workspace_root, current_file, &resolved_path)?;
                    let expanded =
                        interpolate(&template).context("Could not resolve template file body")?;
                    (Some(expanded), PreparedBody::Inline)
                }
            }
        } else {
            let body = request
                .body
                .as_deref()
                .map(|body| interpolate(body).context("Could not resolve request body"))
                .transpose()?;
            (body, PreparedBody::Inline)
        };

        Ok((
            Request {
                method,
                url,
                version: request.version,
                headers,
                body,
            },
            prepared_body,
            accessed_process,
        ))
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
