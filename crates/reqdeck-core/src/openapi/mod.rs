pub mod render;
pub mod resolve;
pub mod schema;

use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

pub use render::plan_import;
pub use resolve::{MAX_REF_DEPTH, MAX_SPEC_BYTES, OpenApiSpec, load_spec, load_spec_str};

/// User-configurable options for planning an OpenAPI import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportOptions {
    pub target_folder: PathBuf,
    pub generate_env: bool,
    pub env_path: PathBuf,
}

/// A single `.http` or `.env` file to be created by an import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedFile {
    pub path: PathBuf,
    pub contents: String,
    pub endpoint_count: usize,
    pub is_env: bool,
}

/// Complete, UI-agnostic plan produced from an OpenAPI spec + options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportPlan {
    pub title: String,
    pub version: String,
    pub endpoint_count: usize,
    pub files: Vec<PlannedFile>,
    pub warnings: Vec<String>,
}

pub(crate) fn validate_target_paths(
    target_folder: &Path,
    generate_env: bool,
    env_path: &Path,
) -> Result<()> {
    if target_folder.as_os_str().is_empty() {
        bail!("Enter a target folder path");
    }
    if generate_env && env_path.as_os_str().is_empty() {
        bail!("Enter an environment file path");
    }
    Ok(())
}

impl ImportPlan {
    /// Retarget planned `.http` and `.env` file paths without re-resolving `$ref`s or
    /// re-rendering endpoint bodies.
    pub fn retarget(
        &self,
        target_folder: &Path,
        generate_env: bool,
        env_path: &Path,
    ) -> Result<Self> {
        validate_target_paths(target_folder, generate_env, env_path)?;
        let mut files = Vec::with_capacity(self.files.len());
        for base in &self.files {
            if base.is_env {
                if generate_env {
                    let mut env_file = base.clone();
                    env_file.path = env_path.to_path_buf();
                    files.push(env_file);
                }
            } else {
                let file_name = base
                    .path
                    .file_name()
                    .map(|name| name.to_os_string())
                    .unwrap_or_else(|| "default.http".into());
                let mut http_file = base.clone();
                http_file.path = target_folder.join(file_name);
                files.push(http_file);
            }
        }
        Ok(Self {
            title: self.title.clone(),
            version: self.version.clone(),
            endpoint_count: self.endpoint_count,
            files,
            warnings: self.warnings.clone(),
        })
    }
}

/// Result metadata returned after a workspace executes an `ImportPlan`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportSummary {
    pub endpoint_count: usize,
    pub http_file_count: usize,
    pub env_file: Option<PathBuf>,
    pub first_http_file: Option<PathBuf>,
    pub warning: Option<String>,
}

/// Build default import options for a loaded OpenAPI specification.
pub fn default_options(spec: &OpenApiSpec) -> ImportOptions {
    ImportOptions {
        target_folder: PathBuf::from(&spec.default_slug),
        generate_env: true,
        env_path: PathBuf::from("env").join(format!("{}.env", spec.default_slug)),
    }
}

/// Portable lowercase ASCII slug safe on Linux and Windows.
pub fn slugify(input: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in input.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || lower == '_' {
            out.push(lower);
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches(['-', '.']).to_owned();
    let mut slug = if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed
    };
    if crate::fs_safe::is_windows_device_name(&slug) {
        slug.push_str("-api");
    }
    slug
}

/// Sanitize a parameter name into a valid ReqDeck variable name (`env::is_valid_name`).
pub fn sanitize_var_name(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_alphanumeric() || matches!(ch, '_' | '.' | '-') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        return "param".into();
    }
    if !out
        .chars()
        .next()
        .is_some_and(|ch| ch.is_alphabetic() || ch == '_')
    {
        out.insert(0, '_');
    }
    out
}
