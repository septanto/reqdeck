use crate::{
    env,
    fs_safe::PathMutation,
    http::HttpResponse,
    response_ref::{CachedResponse, ResponseCache},
    script::{OverlayOp, ScriptVars},
};
use anyhow::Result;
use std::path::{Path, PathBuf};

/// In-memory session state scoped to the active workspace and selected environment.
///
/// Bundling `selected_environment`, `cached_responses`, `script_vars`, and `generation`
/// guarantees all session-scoped state resets together and invalidates in-flight worker
/// outcomes across environment switches or session clears (preventing ABA races).
#[derive(Default)]
pub struct WorkspaceSession {
    selected_environment: Option<PathBuf>,
    /// In-memory cache of the latest HTTP response per `(file, @name)` request.
    /// Cleared on workspace/environment switch and never persisted to disk.
    cached_responses: ResponseCache,
    /// In-memory session overlay of variables written by scripts (`vars.set` / `vars.unset`).
    /// Shares the exact same lifetime as `cached_responses` and is never persisted to disk.
    script_vars: ScriptVars,
    generation: u64,
}

impl WorkspaceSession {
    pub fn selected_environment(&self) -> Option<&Path> {
        self.selected_environment.as_deref()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn cached_responses(&self) -> &ResponseCache {
        &self.cached_responses
    }

    pub fn script_vars(&self) -> &ScriptVars {
        &self.script_vars
    }

    pub fn environment_label(&self) -> String {
        self.selected_environment
            .as_ref()
            .map(|path| {
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .unwrap_or_else(|| "None".into())
    }

    pub fn reset(&mut self, selected_environment: Option<PathBuf>) {
        self.selected_environment = selected_environment;
        self.cached_responses.clear();
        self.script_vars.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn clear(&mut self) {
        self.cached_responses.clear();
        self.script_vars.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn set_environment(&mut self, selected: Option<PathBuf>) {
        if self.selected_environment != selected {
            self.reset(selected);
        }
    }

    pub fn record_named_response(
        &mut self,
        file_path: PathBuf,
        request_id: String,
        response: &HttpResponse,
    ) {
        self.cached_responses
            .insert(file_path, request_id, CachedResponse::from_http(response));
    }

    pub fn apply_script_overlay(&mut self, ops: &[OverlayOp]) -> Result<()> {
        self.script_vars.apply(ops)
    }

    pub fn remove_script_var(&mut self, name: &str) -> bool {
        let removed = self.script_vars.unset(name);
        if removed {
            self.generation = self.generation.wrapping_add(1);
        }
        removed
    }

    pub fn clear_script_vars(&mut self) -> bool {
        if self.script_vars.is_empty() {
            return false;
        }
        self.script_vars.clear();
        self.generation = self.generation.wrapping_add(1);
        true
    }

    pub fn remove_cached_response(&mut self, file_path: &Path, request_id: &str) -> bool {
        let removed = self.cached_responses.remove(file_path, request_id);
        if removed {
            self.generation = self.generation.wrapping_add(1);
        }
        removed
    }

    /// Update cached responses and `selected_environment` after a workspace path mutation.
    /// Returns `true` if the selected environment was invalidated and reset.
    pub fn apply_path_mutation(&mut self, mutation: PathMutation<'_>) -> bool {
        if mutation.is_noop() {
            return false;
        }
        self.cached_responses.apply_path_mutation(mutation);
        let Some(selected) = self.selected_environment.as_deref() else {
            return false;
        };
        if mutation.matches_deleted(selected) {
            self.reset(None);
            return true;
        }
        if let Some(next_path) = mutation.rewrite(selected) {
            if env::is_env_file_path(&next_path) {
                self.selected_environment = Some(next_path);
                return false;
            }
            self.reset(None);
            return true;
        }
        false
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::*;

    #[kani::proof]
    #[kani::unwind(16)]
    fn session_reset_and_environment_switch_advance_generation() {
        let mut session = WorkspaceSession::default();
        let initial_gen = session.generation();

        // Switching from None -> Some("env/a.env") resets and advances generation.
        session.set_environment(Some(PathBuf::from("env/a.env")));
        let gen_after_first = session.generation();
        assert_eq!(gen_after_first, initial_gen.wrapping_add(1));
        assert!(session.script_vars().is_empty());

        // Setting the same environment is a no-op.
        let same_env: bool = kani::any();
        let next_env = if same_env {
            Some(PathBuf::from("env/a.env"))
        } else {
            Some(PathBuf::from("env/b.env"))
        };
        session.set_environment(next_env);

        if same_env {
            assert_eq!(session.generation(), gen_after_first);
        } else {
            assert_eq!(session.generation(), gen_after_first.wrapping_add(1));
            assert!(session.script_vars().is_empty());
        }
    }
}
