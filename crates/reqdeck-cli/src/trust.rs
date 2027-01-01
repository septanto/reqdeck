use reqdeck_core::{runner::ScriptPolicy, state::StateStore};
use std::path::{Path, PathBuf};

/// Resolve the [`ScriptPolicy`] for a CLI `run` invocation without ever mutating `state.json`.
///
/// - `--allow-scripts` runs scripts for this invocation only and is never persisted.
/// - `--no-scripts` skips sidecars with a warning.
/// - With neither flag, reads saved workspace trust via [`StateStore::with_storage_path`]
///   and [`StateStore::is_workspace_trusted`] (never calling `open_workspace` or `flush`).
pub fn resolve_script_policy(
    workspace_root: &Path,
    state_path: Option<PathBuf>,
    allow_scripts: bool,
    no_scripts: bool,
) -> ScriptPolicy {
    if allow_scripts {
        return ScriptPolicy::Run;
    }
    if no_scripts {
        return ScriptPolicy::Skip;
    }
    let store = StateStore::with_storage_path(state_path);
    if store.is_workspace_trusted(workspace_root) {
        ScriptPolicy::Run
    } else {
        ScriptPolicy::Refuse
    }
}
