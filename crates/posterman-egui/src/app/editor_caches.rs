use crate::{editor, variable_tooltip::LazyVariables};
use posterman_core::{
    editor::SyntaxKind, env, fs_safe, parser, script::discover, state::StateStore,
    workspace::Workspace,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
};

struct CachedDocument {
    path: PathBuf,
    buffer_revision: u64,
    doc: Arc<parser::Document>,
    reconciled: bool,
}

struct CachedKnownVars {
    path: PathBuf,
    buffer_revision: u64,
    env_revision: u64,
    known: Option<Arc<BTreeSet<String>>>,
    revision: u64,
}

struct CachedVariables {
    path: PathBuf,
    buffer_revision: u64,
    env_revision: u64,
    variables: Option<Arc<env::Variables>>,
}

struct CachedSidecarStatus {
    tree_revision: u64,
    path: PathBuf,
    has_sidecar: bool,
    paired_http: Option<PathBuf>,
}

/// Key identifying a cached [`env::Variables`] snapshot for the active buffer.
pub(super) struct VariablesCacheKey {
    path: PathBuf,
    buffer_revision: u64,
    env_revision: u64,
}

/// Per-frame editor caches owned by [`super::PostermanApp`]: parsed `.http` document,
/// known variable names for highlighting, lazy hover-inspection variables, and
/// `(tree_revision, path)`-cached sidecar / paired-`.http` lookups.
#[derive(Default)]
pub(super) struct EditorCaches {
    doc: Option<CachedDocument>,
    known_vars: Option<CachedKnownVars>,
    known_vars_seq: u64,
    variables: Option<CachedVariables>,
    sidecar: Option<CachedSidecarStatus>,
}

impl EditorCaches {
    pub(super) fn clear(&mut self) {
        self.doc = None;
        self.known_vars = None;
        self.variables = None;
        self.sidecar = None;
    }

    pub(super) fn cached_document(
        &mut self,
        workspace: &Workspace,
    ) -> Option<Arc<parser::Document>> {
        let buffer = workspace.buffer()?;
        if buffer.syntax_kind() != SyntaxKind::Http {
            return None;
        }
        let rev = buffer.revision();
        if let Some(cached) = &self.doc
            && cached.buffer_revision == rev
            && cached.path.as_path() == buffer.path()
        {
            return Some(Arc::clone(&cached.doc));
        }
        let doc = Arc::new(parser::parse_document(buffer.text()));
        self.doc = Some(CachedDocument {
            path: buffer.path().to_path_buf(),
            buffer_revision: rev,
            doc: Arc::clone(&doc),
            reconciled: false,
        });
        Some(doc)
    }

    pub(super) fn ensure_reconciled_document(
        &mut self,
        workspace: &Workspace,
        state: &mut StateStore,
    ) -> Option<Arc<parser::Document>> {
        let doc = self.cached_document(workspace)?;
        self.reconcile_cached_if_needed(state);
        Some(doc)
    }

    pub(super) fn reconcile_cached_if_needed(&mut self, state: &mut StateStore) {
        if let Some(cached) = &mut self.doc
            && !cached.reconciled
        {
            state.reconcile_file(&cached.path, &cached.doc);
            cached.reconciled = true;
        }
    }

    pub(super) fn cached_known_variables(
        &mut self,
        workspace: &Workspace,
    ) -> (Option<Arc<BTreeSet<String>>>, u64) {
        let Some(buffer) = workspace.buffer() else {
            return (None, 0);
        };
        let buffer_rev = buffer.revision();
        let env_rev = workspace.env_names_revision();
        if let Some(cached) = &self.known_vars
            && cached.buffer_revision == buffer_rev
            && cached.env_revision == env_rev
            && cached.path.as_path() == buffer.path()
        {
            return (cached.known.clone(), cached.revision);
        }
        let known = editor::known_variables(buffer.text(), workspace.env_names()).map(Arc::new);
        self.known_vars_seq = self.known_vars_seq.wrapping_add(1);
        let rev = self.known_vars_seq;
        self.known_vars = Some(CachedKnownVars {
            path: buffer.path().to_path_buf(),
            buffer_revision: buffer_rev,
            env_revision: env_rev,
            known: known.clone(),
            revision: rev,
        });
        (known, rev)
    }

    /// Build a [`LazyVariables`] handle for hover inspection of the open `.http` buffer.
    ///
    /// Returns a pre-populated handle on cache hit, or a deferred loader on cache miss so
    /// no disk or OS environment I/O happens unless a `{{variable}}` is actually hovered.
    pub(super) fn prepare_variables(
        &self,
        workspace: &Workspace,
    ) -> Option<(VariablesCacheKey, LazyVariables)> {
        let root = workspace.root()?;
        let buffer = workspace
            .buffer()
            .filter(|buffer| buffer.syntax_kind() == SyntaxKind::Http)?;
        let buffer_rev = buffer.revision();
        let env_rev = workspace.env_names_revision();
        let key = VariablesCacheKey {
            path: buffer.path().to_path_buf(),
            buffer_revision: buffer_rev,
            env_revision: env_rev,
        };
        if let Some(cached) = &self.variables
            && cached.buffer_revision == buffer_rev
            && cached.env_revision == env_rev
            && cached.path.as_path() == buffer.path()
        {
            return Some((key, LazyVariables::cached(cached.variables.clone())));
        }
        let lazy = LazyVariables::deferred(
            root.to_path_buf(),
            workspace.selected_environment().map(Path::to_path_buf),
            workspace.script_vars().as_values(),
        );
        Some((key, lazy))
    }

    /// Persist the result of a deferred [`LazyVariables`] load if it was triggered this frame.
    pub(super) fn finish_variables(&mut self, key: VariablesCacheKey, lazy: LazyVariables) {
        if let Some(loaded) = lazy.into_newly_loaded() {
            self.variables = Some(CachedVariables {
                path: key.path,
                buffer_revision: key.buffer_revision,
                env_revision: key.env_revision,
                variables: loaded,
            });
        }
    }

    /// Cached `(has_sidecar, paired_http)` lookup for the active buffer, invalidated whenever
    /// `workspace.tree_revision()` or `buffer.path()` changes.
    pub(super) fn sidecar_status(&mut self, workspace: &Workspace) -> (bool, Option<PathBuf>) {
        let (Some(root), Some(buffer)) = (workspace.root(), workspace.buffer()) else {
            return (false, None);
        };
        let tree_rev = workspace.tree_revision();
        let path = buffer.path();
        if let Some(cached) = &self.sidecar
            && cached.tree_revision == tree_rev
            && cached.path.as_path() == path
        {
            return (cached.has_sidecar, cached.paired_http.clone());
        }
        let has_sidecar =
            buffer.syntax_kind() == SyntaxKind::Http && discover::has_sidecar(root, path);
        let paired_http = if buffer.syntax_kind() != SyntaxKind::Http {
            discover::http_path_for_sidecar(path).filter(|http_path| {
                matches!(
                    fs_safe::resolve_regular_no_symlinks(root, http_path),
                    Ok(Some(_))
                )
            })
        } else {
            None
        };
        self.sidecar = Some(CachedSidecarStatus {
            tree_revision: tree_rev,
            path: path.to_path_buf(),
            has_sidecar,
            paired_http: paired_http.clone(),
        });
        (has_sidecar, paired_http)
    }

    /// Returns the paired `.http` path when the open buffer is a `.http.js` sidecar whose
    /// paired `.http` file exists inside the workspace (cached by `(tree_revision, path)`).
    pub(super) fn paired_http_for_open_sidecar(
        &mut self,
        workspace: &Workspace,
    ) -> Option<PathBuf> {
        self.sidecar_status(workspace).1
    }
}
