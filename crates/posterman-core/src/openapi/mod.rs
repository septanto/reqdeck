pub mod render;
pub mod resolve;
pub mod schema;

use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

pub use render::{plan_import, sanitize_var_name, slugify};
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

impl ImportPlan {
    /// Retarget planned `.http` and `.env` file paths without re-resolving `$ref`s or
    /// re-rendering endpoint bodies.
    pub fn retarget(
        &self,
        target_folder: &Path,
        generate_env: bool,
        env_path: &Path,
    ) -> Result<Self> {
        if target_folder.as_os_str().is_empty() {
            bail!("Enter a target folder path");
        }
        if generate_env && env_path.as_os_str().is_empty() {
            bail!("Enter an environment file path");
        }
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
