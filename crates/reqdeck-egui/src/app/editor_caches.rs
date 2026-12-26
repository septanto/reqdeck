use crate::{editor, variable_tooltip::LazyVariables};
use eframe::egui;
use reqdeck_core::{
    editor::SyntaxKind,
    env, explorer, fs_safe,
    http_lang::diagnostics::{self as http_diagnostics, HttpDiagnostic},
    parser,
    script::{
        diagnostics::{self, DiagnosticsContext, ScriptDiagnostic},
        discover,
    },
    state::StateStore,
    workspace::Workspace,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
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
    path: Option<PathBuf>,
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

/// Lightweight summary of a single request block in the paired `.http` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PairedRequestSummary {
    pub(crate) index: usize,
    pub(crate) name: String,
    pub(crate) request_id: Option<String>,
    pub(crate) method: Option<String>,
}

/// Cached metadata extracted from the paired `.http` file of an open `.http.js` sidecar.
#[derive(Clone, Debug, Default)]
pub(crate) struct PairedHttpMeta {
    pub(crate) blocks: Vec<PairedRequestSummary>,
    pub(crate) request_ids: Vec<String>,
}

struct CachedPairedHttpMeta {
    tree_revision: u64,
    sidecar_path: PathBuf,
    http_path: PathBuf,
    meta: Arc<PairedHttpMeta>,
}

const DIAGNOSTICS_DEBOUNCE_SECS: f64 = 0.25;

struct CachedScriptDiagnostics {
    path: PathBuf,
    buffer_revision: u64,
    tree_revision: u64,
    diagnostics: Arc<Vec<ScriptDiagnostic>>,
}

struct PendingScriptDiagnostics {
    path: PathBuf,
    buffer_revision: u64,
    tree_revision: u64,
    first_seen_time: f64,
}

struct CachedHttpDiagnostics {
    path: PathBuf,
    buffer_revision: u64,
    diagnostics: Arc<Vec<HttpDiagnostic>>,
}

struct PendingHttpDiagnostics {
    path: PathBuf,
    buffer_revision: u64,
    first_seen_time: f64,
}

struct CachedWorkspaceFiles {
    tree_revision: u64,
    files: Arc<Vec<PathBuf>>,
}

/// Key identifying a cached [`env::Variables`] snapshot for the active buffer.
pub(super) struct VariablesCacheKey {
    path: Option<PathBuf>,
    buffer_revision: u64,
    env_revision: u64,
}

/// Per-frame editor caches owned by [`super::ReqDeckApp`]: parsed `.http` document,
/// known variable names for highlighting, lazy hover-inspection variables, and
/// `(tree_revision, path)`-cached sidecar / paired-`.http` lookups.
#[derive(Default)]
pub(super) struct EditorCaches {
    doc: Option<CachedDocument>,
    known_vars: Option<CachedKnownVars>,
    known_vars_seq: u64,
    variables: Option<CachedVariables>,
    sidecar: Option<CachedSidecarStatus>,
    paired_http_meta: Option<CachedPairedHttpMeta>,
    script_diagnostics: Option<CachedScriptDiagnostics>,
    pending_script_diagnostics: Option<PendingScriptDiagnostics>,
    http_diagnostics: Option<CachedHttpDiagnostics>,
    pending_http_diagnostics: Option<PendingHttpDiagnostics>,
    workspace_files: Option<CachedWorkspaceFiles>,
}

impl EditorCaches {
    pub(super) fn clear(&mut self) {
        self.doc = None;
        self.known_vars = None;
        self.variables = None;
        self.sidecar = None;
        self.paired_http_meta = None;
        self.script_diagnostics = None;
        self.pending_script_diagnostics = None;
        self.http_diagnostics = None;
        self.pending_http_diagnostics = None;
        self.workspace_files = None;
    }

    /// Drop cached paired `.http` metadata (e.g. after saving or switching files) so newly
    /// added `# @name` blocks or `@var` declarations are picked up immediately.
    pub(super) fn invalidate_paired_http_meta(&mut self) {
        self.paired_http_meta = None;
        self.script_diagnostics = None;
        self.pending_script_diagnostics = None;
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
            path: Some(buffer.path().to_path_buf()),
            buffer_revision: buffer_rev,
            env_revision: env_rev,
        };
        if let Some(cached) = &self.variables
            && cached.buffer_revision == buffer_rev
            && cached.env_revision == env_rev
            && cached.path.as_deref() == Some(buffer.path())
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

    /// Return a cached [`env::Variables`] snapshot for the Variables Inspector popover,
    /// working whether a `.http` file, another file, or no file is open.
    /// Only invoked while the popover is open so no disk I/O occurs when closed.
    pub(super) fn inspector_variables(
        &mut self,
        workspace: &Workspace,
    ) -> Option<Arc<env::Variables>> {
        let root = workspace.root()?;
        let http_buffer = workspace
            .buffer()
            .filter(|buffer| buffer.syntax_kind() == SyntaxKind::Http);
        let path = http_buffer.map(|b| b.path().to_path_buf());
        let buffer_rev = http_buffer.map_or(0, |b| b.revision());
        let env_rev = workspace.env_names_revision();
        if let Some(cached) = &self.variables
            && cached.buffer_revision == buffer_rev
            && cached.env_revision == env_rev
            && cached.path == path
        {
            return cached.variables.clone();
        }
        let source = http_buffer.map_or("", |b| b.text());
        let overlay = workspace.script_vars().as_values();
        let loaded = env::Variables::load_with_overlay_lossy(
            root,
            workspace.selected_environment(),
            source,
            &overlay,
        )
        .ok()
        .map(Arc::new);
        self.variables = Some(CachedVariables {
            path,
            buffer_revision: buffer_rev,
            env_revision: env_rev,
            variables: loaded.clone(),
        });
        loaded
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
                    fs_safe::workspace_regular_file_exists(root, http_path),
                    Ok(true)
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

    /// Cached parsed metadata (blocks and `# @name` IDs) for the paired `.http`
    /// file when the active buffer is a `.http.js` sidecar.
    pub(super) fn paired_http_meta(
        &mut self,
        workspace: &Workspace,
    ) -> Option<Arc<PairedHttpMeta>> {
        let root = workspace.root()?;
        let buffer = workspace.buffer()?;
        let (_, Some(http_path)) = self.sidecar_status(workspace) else {
            return None;
        };
        let tree_rev = workspace.tree_revision();
        let sidecar_path = buffer.path();
        if let Some(cached) = &self.paired_http_meta
            && cached.tree_revision == tree_rev
            && cached.sidecar_path.as_path() == sidecar_path
            && cached.http_path == http_path
        {
            return Some(Arc::clone(&cached.meta));
        }

        let display = fs_safe::format_posix_path(&http_path);
        let source = fs_safe::read_workspace_utf8_optional(
            root,
            &http_path,
            fs_safe::MAX_TEXT_FILE_BYTES,
            &display,
            "8 MiB text file limit",
        )
        .ok()
        .flatten()?;
        let doc = parser::parse_document(&source);
        let mut seen_ids = BTreeSet::new();
        let mut request_ids = Vec::new();
        let mut blocks = Vec::with_capacity(doc.blocks.len());
        for (index, block) in doc.blocks.iter().enumerate() {
            if let Some(id) = &block.request_id
                && seen_ids.insert(id.as_str())
            {
                request_ids.push(id.clone());
            }
            blocks.push(PairedRequestSummary {
                index,
                name: block.name.clone(),
                request_id: block.request_id.clone(),
                method: block.request.as_ref().ok().map(|req| req.method.clone()),
            });
        }
        let meta = Arc::new(PairedHttpMeta {
            blocks,
            request_ids,
        });
        self.paired_http_meta = Some(CachedPairedHttpMeta {
            tree_revision: tree_rev,
            sidecar_path: sidecar_path.to_path_buf(),
            http_path,
            meta: Arc::clone(&meta),
        });
        Some(meta)
    }

    /// Debounced live diagnostics for an open `.http.js` buffer.
    ///
    /// Runs immediately on file open or save (`!buffer.is_dirty()`), and after a 250 ms
    /// typing pause while dirty so fast typing never stalls the frame loop.
    pub(super) fn script_diagnostics(
        &mut self,
        ctx: &egui::Context,
        workspace: &Workspace,
        paired_http: Option<&Path>,
        paired_meta: Option<&PairedHttpMeta>,
    ) -> Arc<Vec<ScriptDiagnostic>> {
        let Some(buffer) = workspace.buffer() else {
            return Arc::new(Vec::new());
        };
        if buffer.syntax_kind() != SyntaxKind::Js {
            return Arc::new(Vec::new());
        }

        let path = buffer.path();
        let rev = buffer.revision();
        let tree_rev = workspace.tree_revision();

        if let Some(cached) = &self.script_diagnostics
            && cached.path.as_path() == path
            && cached.buffer_revision == rev
            && cached.tree_revision == tree_rev
        {
            self.pending_script_diagnostics = None;
            return Arc::clone(&cached.diagnostics);
        }

        let now = ctx.input(|i| i.time);
        let is_new_file = self
            .script_diagnostics
            .as_ref()
            .is_none_or(|c| c.path.as_path() != path);
        let run_now = if is_new_file || !buffer.is_dirty_cached() {
            true
        } else {
            match &self.pending_script_diagnostics {
                Some(pending)
                    if pending.path.as_path() == path
                        && pending.buffer_revision == rev
                        && pending.tree_revision == tree_rev =>
                {
                    let elapsed = (now - pending.first_seen_time).max(0.0);
                    if elapsed >= DIAGNOSTICS_DEBOUNCE_SECS {
                        true
                    } else {
                        ctx.request_repaint_after(Duration::from_secs_f64(
                            (DIAGNOSTICS_DEBOUNCE_SECS - elapsed).max(0.01),
                        ));
                        false
                    }
                }
                _ => {
                    self.pending_script_diagnostics = Some(PendingScriptDiagnostics {
                        path: path.to_path_buf(),
                        buffer_revision: rev,
                        tree_revision: tree_rev,
                        first_seen_time: now,
                    });
                    ctx.request_repaint_after(Duration::from_secs_f64(DIAGNOSTICS_DEBOUNCE_SECS));
                    false
                }
            }
        };

        if !run_now {
            return self
                .script_diagnostics
                .as_ref()
                .filter(|c| c.path.as_path() == path)
                .map(|c| Arc::clone(&c.diagnostics))
                .unwrap_or_else(|| Arc::new(Vec::new()));
        }

        self.pending_script_diagnostics = None;
        let script_posix = fs_safe::format_posix_path(path);
        let paired_name = paired_http.map(fs_safe::format_posix_path);
        let diags = Arc::new(diagnostics::analyze(
            buffer.text(),
            DiagnosticsContext {
                script_path: &script_posix,
                paired_http_name: paired_name.as_deref(),
                paired_request_ids: paired_meta.map(|m| m.request_ids.as_slice()),
            },
        ));
        self.script_diagnostics = Some(CachedScriptDiagnostics {
            path: path.to_path_buf(),
            buffer_revision: rev,
            tree_revision: tree_rev,
            diagnostics: Arc::clone(&diags),
        });
        diags
    }

    /// Cached flat list of regular workspace files (rebuilt only when `workspace.tree_revision()`
    /// changes), powering `< path` / `<@ path` completions with zero disk I/O.
    pub(super) fn workspace_files(&mut self, workspace: &Workspace) -> Arc<Vec<PathBuf>> {
        let tree_rev = workspace.tree_revision();
        if let Some(cached) = &self.workspace_files
            && cached.tree_revision == tree_rev
        {
            return Arc::clone(&cached.files);
        }
        let arc = Arc::new(explorer::file_paths(workspace.tree()));
        self.workspace_files = Some(CachedWorkspaceFiles {
            tree_revision: tree_rev,
            files: Arc::clone(&arc),
        });
        arc
    }

    /// Debounced live syntax & structural diagnostics for an open `.http` buffer.
    ///
    /// Runs immediately on file open or save (`!buffer.is_dirty_cached()`), and after a 250 ms
    /// typing pause while dirty so fast typing never stalls the frame loop.
    pub(super) fn http_diagnostics(
        &mut self,
        ctx: &egui::Context,
        workspace: &Workspace,
        doc: Option<&parser::Document>,
    ) -> Arc<Vec<HttpDiagnostic>> {
        let Some(buffer) = workspace.buffer() else {
            return Arc::new(Vec::new());
        };
        if buffer.syntax_kind() != SyntaxKind::Http {
            return Arc::new(Vec::new());
        }
        let Some(doc) = doc else {
            return Arc::new(Vec::new());
        };

        let path = buffer.path();
        let rev = buffer.revision();

        if let Some(cached) = &self.http_diagnostics
            && cached.path.as_path() == path
            && cached.buffer_revision == rev
        {
            self.pending_http_diagnostics = None;
            return Arc::clone(&cached.diagnostics);
        }

        let now = ctx.input(|i| i.time);
        let is_new_file = self
            .http_diagnostics
            .as_ref()
            .is_none_or(|c| c.path.as_path() != path);
        let run_now = if is_new_file || !buffer.is_dirty_cached() {
            true
        } else {
            match &self.pending_http_diagnostics {
                Some(pending)
                    if pending.path.as_path() == path && pending.buffer_revision == rev =>
                {
                    let elapsed = (now - pending.first_seen_time).max(0.0);
                    if elapsed >= DIAGNOSTICS_DEBOUNCE_SECS {
                        true
                    } else {
                        ctx.request_repaint_after(Duration::from_secs_f64(
                            (DIAGNOSTICS_DEBOUNCE_SECS - elapsed).max(0.01),
                        ));
                        false
                    }
                }
                _ => {
                    self.pending_http_diagnostics = Some(PendingHttpDiagnostics {
                        path: path.to_path_buf(),
                        buffer_revision: rev,
                        first_seen_time: now,
                    });
                    ctx.request_repaint_after(Duration::from_secs_f64(DIAGNOSTICS_DEBOUNCE_SECS));
                    false
                }
            }
        };

        if !run_now {
            return self
                .http_diagnostics
                .as_ref()
                .filter(|c| c.path.as_path() == path)
                .map(|c| Arc::clone(&c.diagnostics))
                .unwrap_or_else(|| Arc::new(Vec::new()));
        }

        self.pending_http_diagnostics = None;
        let diags = Arc::new(http_diagnostics::analyze(buffer.text(), doc));
        self.http_diagnostics = Some(CachedHttpDiagnostics {
            path: path.to_path_buf(),
            buffer_revision: rev,
            diagnostics: Arc::clone(&diags),
        });
        diags
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::fs;

    fn set_ctx_time(ctx: &egui::Context, time: f64) {
        let input = egui::RawInput {
            time: Some(time),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |_| {});
        out.textures_delta.clear();
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        #[test]
        fn http_diagnostics_debounce_and_cache_invalidation_invariants(
            dt_steps in prop::collection::vec(0.01f64..0.20, 1..8),
        ) {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join("api.http"), "GET https://example.test\n").unwrap();

            let mut workspace = Workspace::default();
            workspace.open(dir.path()).unwrap();
            workspace.select(Path::new("api.http")).unwrap();

            let ctx = egui::Context::default();
            let mut caches = EditorCaches::default();

            // Clean open runs diagnostics immediately without queuing debounce.
            set_ctx_time(&ctx, 1.0);
            let doc1 = caches.cached_document(&workspace).unwrap();
            let doc1_hit = caches.cached_document(&workspace).unwrap();
            prop_assert!(Arc::ptr_eq(&doc1, &doc1_hit));

            let clean_diags = caches.http_diagnostics(&ctx, &workspace, Some(&doc1));
            prop_assert!(caches.pending_http_diagnostics.is_none());
            prop_assert!(clean_diags.is_empty());

            // Dirty edit with an invalid placeholder starts the 250ms debounce window.
            workspace
                .buffer_mut()
                .unwrap()
                .edit_text(|t| *t = "GET https://example.test/{{}}\n".into());
            let doc2 = caches.cached_document(&workspace).unwrap();
            prop_assert!(!Arc::ptr_eq(&doc1, &doc2));

            let mut now = 1.0f64;
            let start_time = now;
            set_ctx_time(&ctx, now);
            let _ = caches.http_diagnostics(&ctx, &workspace, Some(&doc2));
            prop_assert!(caches.pending_http_diagnostics.is_some());

            for dt in dt_steps {
                now += dt;
                set_ctx_time(&ctx, now);
                let _ = caches.http_diagnostics(&ctx, &workspace, Some(&doc2));
                if now - start_time < DIAGNOSTICS_DEBOUNCE_SECS {
                    prop_assert!(caches.pending_http_diagnostics.is_some());
                } else {
                    prop_assert!(caches.pending_http_diagnostics.is_none());
                    break;
                }
            }

            // Advancing past the debounce window always settles pending diagnostics.
            now = start_time + DIAGNOSTICS_DEBOUNCE_SECS + 0.05;
            set_ctx_time(&ctx, now);
            let settled = caches.http_diagnostics(&ctx, &workspace, Some(&doc2));
            prop_assert!(caches.pending_http_diagnostics.is_none());
            prop_assert!(!settled.is_empty());
            prop_assert_eq!(
                caches.http_diagnostics.as_ref().map(|c| c.buffer_revision),
                Some(workspace.buffer().unwrap().revision())
            );

            // Clearing empties all cached entries.
            caches.clear();
            prop_assert!(caches.doc.is_none());
            prop_assert!(caches.known_vars.is_none());
            prop_assert!(caches.variables.is_none());
            prop_assert!(caches.sidecar.is_none());
            prop_assert!(caches.paired_http_meta.is_none());
            prop_assert!(caches.script_diagnostics.is_none());
            prop_assert!(caches.pending_script_diagnostics.is_none());
            prop_assert!(caches.http_diagnostics.is_none());
            prop_assert!(caches.pending_http_diagnostics.is_none());
            prop_assert!(caches.workspace_files.is_none());
        }
    }
}
