pub mod render;
pub mod resolve;
pub mod schema;

use std::path::PathBuf;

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
