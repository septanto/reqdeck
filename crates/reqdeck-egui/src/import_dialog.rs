use crate::import_ui::{
    DebouncedCollisionState, NativeFilePicker, PollPicker, SourceFileRowConfig,
    show_destination_fields, show_import_footer, show_plan_preview_list, show_source_file_row,
    show_warnings_section,
};
use eframe::egui;
use reqdeck_core::{
    fs_safe,
    openapi::{self, ImportOptions, ImportPlan},
    workspace::Workspace,
};
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
};

type LoadResult = Result<(ImportOptions, ImportPlan), String>;

pub enum ImportAction {
    Import(ImportPlan),
    Cancel,
}

pub struct ImportDialog {
    pub source_path: String,
    pub target_folder: String,
    pub generate_env: bool,
    pub env_path: String,
    /// Initial rendered plan so changing `target_folder` or `env_path` only retargets
    /// paths instead of re-resolving `$ref`s and re-rendering.
    base_plan: Option<ImportPlan>,
    plan: Option<ImportPlan>,
    collisions: DebouncedCollisionState,
    pub error: Option<String>,
    picker: NativeFilePicker<()>,
    loader: Option<mpsc::Receiver<LoadResult>>,
    focus_source: bool,
}

impl ImportDialog {
    pub fn new() -> Self {
        Self {
            source_path: String::new(),
            target_folder: String::new(),
            generate_env: true,
            env_path: String::new(),
            base_plan: None,
            plan: None,
            collisions: DebouncedCollisionState::default(),
            error: None,
            picker: NativeFilePicker::default(),
            loader: None,
            focus_source: true,
        }
    }

    #[cfg(test)]
    pub fn plan(&self) -> Option<&ImportPlan> {
        self.plan.as_ref()
    }

    #[cfg(test)]
    pub fn is_loading(&self) -> bool {
        self.loader.is_some()
    }

    #[cfg(test)]
    pub fn has_collisions(&self) -> bool {
        self.collisions.has_collisions()
    }

    pub fn can_import(&self) -> bool {
        self.loader.is_none()
            && self.plan.is_some()
            && self.collisions.is_ready()
            && self.error.is_none()
    }

    fn apply_loaded_spec(
        &mut self,
        defaults: ImportOptions,
        plan: ImportPlan,
        workspace: &Workspace,
    ) {
        self.target_folder = fs_safe::format_posix_path(&defaults.target_folder);
        self.generate_env = defaults.generate_env;
        self.env_path = fs_safe::format_posix_path(&defaults.env_path);
        self.base_plan = Some(plan.clone());
        self.error = None;
        self.plan = Some(plan);
        self.collisions.clear_all();
        self.revalidate_collisions(workspace);
    }

    fn clear_loaded_state(&mut self, error: String) {
        self.base_plan = None;
        self.plan = None;
        self.collisions.clear_all();
        self.error = Some(error);
    }

    /// Synchronously load a spec and compute the import plan (used by unit tests).
    #[cfg(test)]
    pub fn load_from_path(&mut self, path: &Path, workspace: &Workspace) {
        self.source_path = path.display().to_string();
        self.loader = None;
        match load_and_plan(path) {
            Ok((defaults, plan)) => {
                self.apply_loaded_spec(defaults, plan, workspace);
            }
            Err(err) => {
                self.clear_loaded_state(err);
            }
        }
    }

    /// Offload OpenAPI parsing and initial `.http` rendering onto a background worker thread.
    fn start_load_from_path(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.source_path = path.display().to_string();
        self.error = None;
        self.collisions.cancel_pending();
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        self.loader = Some(receiver);
        let spawn = std::thread::Builder::new()
            .name("reqdeck-openapi".into())
            .spawn(move || {
                let _ = sender.send(load_and_plan(&path));
                ctx.request_repaint();
            });
        if let Err(err) = spawn {
            self.loader = None;
            self.clear_loaded_state(format!("Could not start OpenAPI loader: {err}"));
        }
    }

    fn poll_loader(&mut self, workspace: &Workspace) {
        let Some(receiver) = &self.loader else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok((defaults, plan))) => {
                self.loader = None;
                self.apply_loaded_spec(defaults, plan, workspace);
            }
            Ok(Err(err)) => {
                self.loader = None;
                self.clear_loaded_state(err);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.loader = None;
                self.clear_loaded_state("OpenAPI loader stopped unexpectedly".into());
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    /// Retarget planned file paths from the already-rendered `.http` files without
    /// re-resolving `$ref`s or re-rendering endpoints.
    fn retarget_plan_paths(&mut self) -> bool {
        let Some(base_plan) = &self.base_plan else {
            self.plan = None;
            self.collisions.clear_all();
            return false;
        };
        let target_folder = PathBuf::from(self.target_folder.trim());
        let env_path = PathBuf::from(self.env_path.trim());
        match base_plan.retarget(&target_folder, self.generate_env, &env_path) {
            Ok(plan) => {
                self.collisions.clear_plan_error();
                self.plan = Some(plan);
                true
            }
            Err(err) => {
                self.plan = None;
                self.collisions.set_plan_error(err.to_string());
                false
            }
        }
    }

    pub fn revalidate_collisions(&mut self, workspace: &Workspace) {
        if let Some(plan) = &self.plan {
            self.collisions
                .apply_validation(workspace.validate_import_plan(plan));
        } else {
            self.collisions.clear_collisions();
        }
    }

    pub fn recompute_plan(&mut self, workspace: &Workspace) {
        self.collisions.cancel_pending();
        if self.retarget_plan_paths() {
            self.revalidate_collisions(workspace);
        }
    }

    fn start_file_picker(&mut self, ctx: &egui::Context, initial_dir: Option<PathBuf>) {
        if let Err(err) = self.picker.start(ctx, (), "reqdeck-rfd", move || {
            let mut dialog = rfd::FileDialog::new()
                .set_title("Import OpenAPI specification")
                .add_filter("OpenAPI", &["yaml", "yml", "json"]);
            if let Some(dir) = initial_dir {
                dialog = dialog.set_directory(dir);
            }
            dialog.pick_file()
        }) {
            self.error = Some(format!("Could not open file picker: {err}"));
        }
    }

    fn poll_file_picker(&mut self, ctx: &egui::Context) {
        match self.picker.poll() {
            PollPicker::Picked((), Some(path)) => self.start_load_from_path(ctx, path),
            PollPicker::Picked((), None) | PollPicker::Idle => {}
            PollPicker::Disconnected => {
                self.error = Some("The file picker stopped unexpectedly".into());
            }
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, workspace: &Workspace) -> Option<ImportAction> {
        self.poll_file_picker(ctx);
        self.poll_loader(workspace);

        let now = ctx.input(|i| i.time);
        if self.collisions.poll_due(ctx, now) {
            self.revalidate_collisions(workspace);
        }

        let mut action = None;
        let (_, should_close) = crate::theme::show_modal(
            ctx,
            "openapi_import",
            560.0,
            300.0,
            "Import OpenAPI specification",
            false,
            |ui, p| {
                let width = ui.available_width();
                ui.label(
                    egui::RichText::new(
                        "OpenAPI 3.0 / 3.1 (.yaml, .yml, or .json). Existing files are never overwritten.",
                    )
                    .small()
                    .color(p.weak),
                );
                ui.add_space(6.0);

                // Source file row
                let loading = self.loader.is_some();
                let source_row = show_source_file_row(
                    ui,
                    &mut self.source_path,
                    Some(&mut self.focus_source),
                    SourceFileRowConfig {
                        label: "Spec file:",
                        id_salt: "openapi_source_path",
                        hint: "/path/to/openapi.yaml",
                        load_label: "Load",
                        load_primary: true,
                        input_width: (width - 230.0).max(140.0),
                        loading,
                        picker_busy: self.picker.is_busy(),
                        show_clear: false,
                    },
                    p,
                );
                if source_row.browse {
                    self.start_file_picker(ctx, workspace.root().map(Path::to_path_buf));
                }
                if source_row.load && !loading {
                    let trimmed = self.source_path.trim().to_owned();
                    if trimmed.is_empty() {
                        self.error = Some("Enter an OpenAPI specification file path".into());
                    } else {
                        self.start_load_from_path(ctx, PathBuf::from(trimmed));
                    }
                }

                if loading {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            egui::RichText::new("Loading OpenAPI specification…").color(p.weak),
                        );
                    });
                }

                if self.base_plan.is_some() && !loading {
                    ui.add_space(8.0);
                    let (text_changed, toggle_changed) = show_destination_fields(
                        ui,
                        &mut self.target_folder,
                        &mut self.generate_env,
                        &mut self.env_path,
                        "openapi_target_folder",
                        "openapi_env_path",
                        p,
                    );
                    if toggle_changed {
                        self.recompute_plan(workspace);
                    } else if text_changed && self.retarget_plan_paths() {
                        self.collisions.schedule(ctx, now);
                    }
                }

                if !loading && let Some(plan) = &self.plan {
                    ui.add_space(8.0);
                    ui.separator();
                    let header = if plan.version.is_empty() {
                        format!(
                            "{} · {} endpoints → {} files",
                            plan.title,
                            plan.endpoint_count,
                            plan.files.len()
                        )
                    } else {
                        format!(
                            "{} v{} · {} endpoints → {} files",
                            plan.title,
                            plan.version,
                            plan.endpoint_count,
                            plan.files.len()
                        )
                    };
                    ui.label(egui::RichText::new(header).strong().color(p.text));
                    ui.add_space(4.0);

                    show_plan_preview_list(
                        ui,
                        "openapi_preview_list",
                        plan.files.iter().map(|file| {
                            let suffix = if file.is_env {
                                "(environment)".to_owned()
                            } else {
                                let noun = if file.endpoint_count == 1 {
                                    "endpoint"
                                } else {
                                    "endpoints"
                                };
                                format!("({} {noun})", file.endpoint_count)
                            };
                            (file.path.as_path(), suffix)
                        }),
                        &self.collisions.path_errors,
                        p,
                    );
                    show_warnings_section(ui, "openapi_warnings_list", &plan.warnings, 100.0, p);
                }

                self.collisions.show_errors(ui, self.error.as_deref(), p);

                let (cancel_clicked, import_clicked) =
                    show_import_footer(ui, self.can_import(), false, p);
                if cancel_clicked {
                    self.picker.cancel();
                    self.loader = None;
                    action = Some(ImportAction::Cancel);
                } else if import_clicked && let Some(plan) = self.plan.clone() {
                    action = Some(ImportAction::Import(plan));
                }
            },
        );

        if should_close {
            self.picker.cancel();
            self.loader = None;
            Some(ImportAction::Cancel)
        } else {
            action
        }
    }
}

fn load_and_plan(path: &Path) -> LoadResult {
    let spec = openapi::load_spec(path).map_err(|err| format!("{err:#}"))?;
    let defaults = openapi::default_options(&spec);
    let plan = openapi::plan_import(&spec, &defaults).map_err(|err| format!("{err:#}"))?;
    Ok((defaults, plan))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::key_input;
    use std::fs;

    #[test]
    fn loads_spec_detects_collisions_and_escape_cancels() {
        let dir = tempfile::tempdir().unwrap();
        let spec_path = dir.path().join("petstore.yaml");
        fs::write(
            &spec_path,
            "openapi: 3.0.3\ninfo:\n  title: Petstore\n  version: 1.0\npaths:\n  /pets:\n    get:\n      tags: [Pets]\n      responses:\n        '200':\n          description: ok\n",
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();

        let mut dialog = ImportDialog::new();
        assert!(!dialog.can_import());

        dialog.load_from_path(&spec_path, &ws);
        assert!(dialog.can_import());
        assert_eq!(dialog.plan().unwrap().endpoint_count, 1);

        // Retargeting invalidates plan_error without wiping an unrelated dialog.error.
        dialog.error = Some("previous commit failed".into());
        dialog.target_folder = "petstore_v2".into();
        dialog.recompute_plan(&ws);
        assert_eq!(dialog.error.as_deref(), Some("previous commit failed"));
        dialog.error = None;
        dialog.target_folder = "petstore".into();
        dialog.recompute_plan(&ws);
        assert!(dialog.can_import());

        // Creating a colliding file disables Import after recomputing.
        fs::create_dir(dir.path().join("petstore")).unwrap();
        fs::write(dir.path().join("petstore/pets.http"), "existing").unwrap();
        dialog.recompute_plan(&ws);
        assert!(dialog.has_collisions());
        assert!(!dialog.can_import());

        // Escape cancels cleanly.
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(dialog.show(ui.ctx(), &ws).is_none());
        })
        .textures_delta
        .clear();
        ctx.run_ui(key_input(egui::Key::Escape), |ui| {
            assert!(matches!(
                dialog.show(ui.ctx(), &ws),
                Some(ImportAction::Cancel)
            ));
        })
        .textures_delta
        .clear();
    }
}
