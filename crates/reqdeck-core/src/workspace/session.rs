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

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const ENVS: &[&str] = &["env/dev.env", "env/prod.env", "env/staging.env"];

    #[derive(Clone, Debug)]
    enum SessionOp {
        SetEnv(Option<usize>),
        SetScriptVar { name: String, value: String },
        Clear,
        Reset(Option<usize>),
        RenameEnvInPlace,
        RenameEnvOutsideEnvDir,
        DeleteDevEnv,
    }

    fn op_strategy() -> impl Strategy<Value = SessionOp> {
        prop_oneof![
            prop::option::of(0usize..ENVS.len()).prop_map(SessionOp::SetEnv),
            ("[a-zA-Z_][a-zA-Z0-9_]{0,6}", "[a-z0-9]{1,8}")
                .prop_map(|(name, value)| SessionOp::SetScriptVar { name, value }),
            Just(SessionOp::Clear),
            prop::option::of(0usize..ENVS.len()).prop_map(SessionOp::Reset),
            Just(SessionOp::RenameEnvInPlace),
            Just(SessionOp::RenameEnvOutsideEnvDir),
            Just(SessionOp::DeleteDevEnv),
        ]
    }

    proptest! {
        #[test]
        fn workspace_session_generation_and_path_mutation_invariants(
            ops in prop::collection::vec(op_strategy(), 1..40),
        ) {
            let mut session = WorkspaceSession::default();

            for op in ops {
                let prev_gen = session.generation();
                match op {
                    SessionOp::SetEnv(idx) => {
                        let next = idx.map(|i| PathBuf::from(ENVS[i]));
                        let changed = session.selected_environment().map(Path::to_path_buf) != next;
                        session.set_environment(next.clone());
                        prop_assert_eq!(session.selected_environment(), next.as_deref());
                        if changed {
                            prop_assert_eq!(session.generation(), prev_gen.wrapping_add(1));
                            prop_assert!(session.script_vars().is_empty());
                        } else {
                            prop_assert_eq!(session.generation(), prev_gen);
                        }
                    }
                    SessionOp::SetScriptVar { name, value } => {
                        let _ = session.apply_script_overlay(&[OverlayOp::Set { name, value }]);
                        prop_assert_eq!(session.generation(), prev_gen);
                    }
                    SessionOp::Clear => {
                        session.clear();
                        prop_assert_eq!(session.generation(), prev_gen.wrapping_add(1));
                        prop_assert!(session.script_vars().is_empty());
                    }
                    SessionOp::Reset(idx) => {
                        let next = idx.map(|i| PathBuf::from(ENVS[i]));
                        session.reset(next.clone());
                        prop_assert_eq!(session.selected_environment(), next.as_deref());
                        prop_assert_eq!(session.generation(), prev_gen.wrapping_add(1));
                        prop_assert!(session.script_vars().is_empty());
                    }
                    SessionOp::RenameEnvInPlace => {
                        let was_dev = session.selected_environment() == Some(Path::new("env/dev.env"));
                        let invalidated = session.apply_path_mutation(PathMutation::FileRenamed {
                            old: Path::new("env/dev.env"),
                            new: Path::new("env/local.env"),
                        });
                        prop_assert!(!invalidated);
                        if was_dev {
                            prop_assert_eq!(
                                session.selected_environment(),
                                Some(Path::new("env/local.env"))
                            );
                        }
                    }
                    SessionOp::RenameEnvOutsideEnvDir => {
                        let was_prod = session.selected_environment() == Some(Path::new("env/prod.env"));
                        let invalidated = session.apply_path_mutation(PathMutation::FileRenamed {
                            old: Path::new("env/prod.env"),
                            new: Path::new("prod.txt"),
                        });
                        prop_assert_eq!(invalidated, was_prod);
                        if was_prod {
                            prop_assert!(session.selected_environment().is_none());
                            prop_assert!(session.script_vars().is_empty());
                            prop_assert_eq!(session.generation(), prev_gen.wrapping_add(1));
                        }
                    }
                    SessionOp::DeleteDevEnv => {
                        let was_dev = session.selected_environment() == Some(Path::new("env/dev.env"));
                        let invalidated = session.apply_path_mutation(PathMutation::FileDeleted(
                            Path::new("env/dev.env"),
                        ));
                        prop_assert_eq!(invalidated, was_dev);
                        if was_dev {
                            prop_assert!(session.selected_environment().is_none());
                            prop_assert!(session.script_vars().is_empty());
                            prop_assert_eq!(session.generation(), prev_gen.wrapping_add(1));
                        }
                    }
                }
            }
        }
    }
}
