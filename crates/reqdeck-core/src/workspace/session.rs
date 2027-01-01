use crate::{
    env,
    fs_safe::PathMutation,
    http::HttpResponse,
    response_ref::{CachedResponse, ResponseCache},
    runner::{StepStatus, classify_outcome},
    script::{OverlayOp, ScriptOutcome, ScriptVars},
};
use anyhow::Result;
use std::path::{Path, PathBuf};

/// What [`WorkspaceSession::record_outcome`] concluded about a finished request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedOutcome {
    pub status: StepStatus,
    /// The `# @name` the response was cached under.
    pub cached_as: Option<String>,
    /// Why the script's variable changes could not be saved.
    pub overlay_error: Option<String>,
}

/// In-memory session state scoped to the active workspace and selected environment.
///
/// Bundling `selected_environment`, `cached_responses`, `script_vars`, `known_secrets`, and
/// `generation` guarantees all session-scoped state resets together and invalidates in-flight worker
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
    /// Every secret seen so far. Kept across requests because a value can travel to a later
    /// one under another name, such as `vars.set("x", vars.env("DEPLOY"))`.
    known_secrets: env::SecretMask,
    generation: u64,
}

impl WorkspaceSession {
    pub fn selected_environment(&self) -> Option<&Path> {
        self.selected_environment.as_deref()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn rename_cached_response(&mut self, file: &Path, old: &str, new: &str) {
        self.cached_responses.rename_id(file, old, new);
    }

    pub fn cached_responses(&self) -> &ResponseCache {
        &self.cached_responses
    }

    pub fn script_vars(&self) -> &ScriptVars {
        &self.script_vars
    }

    pub fn known_secrets(&self) -> &env::SecretMask {
        &self.known_secrets
    }

    pub fn remember_secrets(&mut self, secrets: &env::SecretMask) {
        self.known_secrets.merge(secrets);
    }

    pub fn environment_label(&self) -> String {
        self.selected_environment
            .as_deref()
            .map(crate::env::env_label)
            .unwrap_or_else(|| "None".into())
    }

    pub fn reset(&mut self, selected_environment: Option<PathBuf>) {
        self.selected_environment = selected_environment;
        self.clear();
    }

    pub fn clear(&mut self) {
        self.cached_responses.clear();
        self.script_vars.clear();
        self.known_secrets = env::SecretMask::default();
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn set_environment(&mut self, selected: Option<PathBuf>) {
        if self.selected_environment != selected {
            self.reset(selected);
        }
    }

    /// Commit a finished request to the session: remember its secrets, save its script
    /// variables, cache its named response, and classify the result.
    ///
    /// Shared by [`crate::runner::Runner`] and the GUI so both chain requests the same way.
    pub fn record_outcome(
        &mut self,
        file_path: &Path,
        request_id: Option<&str>,
        outcome: &ScriptOutcome,
        cancelled: bool,
    ) -> RecordedOutcome {
        let overlay_error = self
            .apply_script_overlay(&outcome.overlay)
            .err()
            .map(|err| format!("Could not apply script variables: {err:#}"));
        self.remember_secrets(&outcome.observed_secrets);
        let secret_vars = env::SecretMask::from_values(
            self.script_vars
                .iter()
                .filter(|(name, _)| env::is_secret_name(name))
                .map(|(_, value)| value.to_owned()),
        );
        self.remember_secrets(&secret_vars);

        let mut cached_as = None;
        if let (Ok(response), Some(id)) = (&outcome.response, request_id) {
            self.record_named_response(file_path.to_path_buf(), id.to_owned(), response);
            cached_as = Some(id.to_owned());
        }

        let mut status = classify_outcome(&outcome.response, outcome.report.as_ref(), cancelled);
        if overlay_error.is_some() && status == StepStatus::Passed {
            status = StepStatus::ScriptError;
        }
        RecordedOutcome {
            status,
            cached_as,
            overlay_error,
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

    fn outcome(overlay: Vec<OverlayOp>) -> ScriptOutcome {
        ScriptOutcome {
            response: Ok(HttpResponse {
                status: 200,
                reason: "OK".into(),
                url: "http://127.0.0.1/".into(),
                elapsed: std::time::Duration::ZERO,
                headers: Vec::new(),
                body: b"ok".to_vec(),
                json_tree: None,
                format: crate::response_format::ResponseFormat::Plain,
                prepared: None,
            }),
            overlay,
            observed_secrets: env::SecretMask::from_values(["hunter22".to_owned()]),
            ..ScriptOutcome::worker_stopped()
        }
    }

    fn set(name: &str, value: &str) -> OverlayOp {
        OverlayOp::Set {
            name: name.into(),
            value: value.into(),
        }
    }

    #[test]
    fn record_outcome_commits_everything_and_environment_switch_forgets_it() {
        let file = Path::new("a.http");
        let mut session = WorkspaceSession::default();
        let recorded = session.record_outcome(
            file,
            Some("login"),
            &outcome(vec![set("api_token", "tok-12345")]),
            false,
        );
        assert_eq!(recorded.status, StepStatus::Passed);
        assert_eq!(recorded.cached_as.as_deref(), Some("login"));
        assert!(
            session
                .script_vars()
                .as_values_ref()
                .contains_key("api_token")
        );
        assert_eq!(
            session.known_secrets().mask("hunter22 tok-12345"),
            "*** ***"
        );

        session.set_environment(Some("env/dev.env".into()));
        assert!(session.known_secrets().is_empty());
        assert!(session.script_vars().is_empty());
    }

    #[test]
    fn record_outcome_reports_a_script_error_when_variables_cannot_be_saved() {
        let mut session = WorkspaceSession::default();
        let recorded = session.record_outcome(
            Path::new("a.http"),
            None,
            &outcome(vec![set("1bad", "value")]),
            false,
        );
        assert_eq!(recorded.status, StepStatus::ScriptError);
        assert!(recorded.overlay_error.is_some());
        assert!(session.script_vars().is_empty());
    }

    const ENVS: &[&str] = &["env/dev.env", "env/prod.env", "env/staging.env"];

    #[derive(Clone, Debug)]
    enum SessionOp {
        SetEnv(Option<usize>),
        SetScriptVar { name: String, value: String },
        RememberSecret,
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
            Just(SessionOp::RememberSecret),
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
                            prop_assert!(session.known_secrets().is_empty());
                        } else {
                            prop_assert_eq!(session.generation(), prev_gen);
                        }
                    }
                    SessionOp::SetScriptVar { name, value } => {
                        let _ = session.apply_script_overlay(&[OverlayOp::Set { name, value }]);
                        prop_assert_eq!(session.generation(), prev_gen);
                    }
                    SessionOp::RememberSecret => {
                        session.remember_secrets(&env::SecretMask::from_values([
                            "hunter22".to_owned(),
                        ]));
                        prop_assert_eq!(session.generation(), prev_gen);
                    }
                    SessionOp::Clear => {
                        session.clear();
                        prop_assert_eq!(session.generation(), prev_gen.wrapping_add(1));
                        prop_assert!(session.script_vars().is_empty());
                        prop_assert!(session.known_secrets().is_empty());
                    }
                    SessionOp::Reset(idx) => {
                        let next = idx.map(|i| PathBuf::from(ENVS[i]));
                        session.reset(next.clone());
                        prop_assert_eq!(session.selected_environment(), next.as_deref());
                        prop_assert_eq!(session.generation(), prev_gen.wrapping_add(1));
                        prop_assert!(session.script_vars().is_empty());
                        prop_assert!(session.known_secrets().is_empty());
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
                            prop_assert!(session.known_secrets().is_empty());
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
                            prop_assert!(session.known_secrets().is_empty());
                            prop_assert_eq!(session.generation(), prev_gen.wrapping_add(1));
                        }
                    }
                }
            }
        }
    }
}
