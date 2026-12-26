use super::Values;
use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;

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

pub(super) fn parse_env_names(source: &str, out: &mut BTreeSet<String>) -> Result<()> {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProcessEnvRef<'a> {
    NotProcessEnv,
    Valid(&'a str),
    Incomplete,
    InvalidName(&'a str),
}

pub(super) fn classify_process_env_ref(expr: &str) -> ProcessEnvRef<'_> {
    if expr == "$env" || expr == "$env." {
        return ProcessEnvRef::Incomplete;
    }
    if let Some(name) = expr.strip_prefix("$env.") {
        if !is_valid_name(name) {
            return ProcessEnvRef::InvalidName(name);
        }
        return ProcessEnvRef::Valid(name);
    }
    ProcessEnvRef::NotProcessEnv
}

/// Parse an explicit process environment placeholder (`$env.<NAME>`).
///
/// Returns:
/// - `Ok(None)` when `expr` is not a `$env` reference.
/// - `Ok(Some(name))` when `expr` is `$env.<valid_name>`.
/// - `Err(_)` when `expr` is incomplete (`$env` / `$env.`) or has an invalid variable name.
pub fn parse_process_env_ref(expr: &str) -> Result<Option<&str>> {
    match classify_process_env_ref(expr) {
        ProcessEnvRef::NotProcessEnv => Ok(None),
        ProcessEnvRef::Valid(name) => Ok(Some(name)),
        ProcessEnvRef::Incomplete => {
            bail!("Incomplete process environment reference: expected $env.<NAME>")
        }
        ProcessEnvRef::InvalidName(name) => {
            bail!("Invalid process environment variable name: {name}")
        }
    }
}

pub(super) fn scan_file_variables<F>(source: &str, strict: bool, mut on_entry: F) -> Result<()>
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
