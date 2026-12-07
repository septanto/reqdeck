use eframe::egui;
use posterman_core::{
    openapi::{self, ImportOptions, ImportPlan, OpenApiSpec, PlannedFile},
    workspace::Workspace,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

const VALIDATE_DEBOUNCE_SECS: f64 = 0.15;

static IMPORT_PICKER_OPEN: AtomicBool = AtomicBool::new(false);

struct PickerGuard;
impl Drop for PickerGuard {
    fn drop(&mut self) {
        IMPORT_PICKER_OPEN.store(false, Ordering::Release);
    }
}

type LoadResult = Result<(OpenApiSpec, ImportOptions, ImportPlan), String>;

pub enum ImportAction {
    Import(ImportPlan),
    Cancel,
}

pub struct ImportDialog {
    pub source_path: String,
    pub target_folder: String,
    pub generate_env: bool,
    pub env_path: String,
    spec: Option<OpenApiSpec>,
    /// Pre-rendered `.http` files (`(file_name, PlannedFile)`) so changing `target_folder`
    /// or `env_path` only retargets paths instead of re-resolving `$ref`s and re-rendering.
    base_http_files: Vec<(String, PlannedFile)>,
    base_env_file: Option<PlannedFile>,
    base_warnings: Vec<String>,
    base_endpoint_count: usize,
    plan: Option<ImportPlan>,
    path_errors: HashMap<PathBuf, String>,
    general_errors: Vec<String>,
    pub error: Option<String>,
    picker: Option<mpsc::Receiver<Option<PathBuf>>>,
    loader: Option<mpsc::Receiver<LoadResult>>,
    pending_validate_at: Option<f64>,
    focus_source: bool,
}

impl ImportDialog {
    pub fn new() -> Self {
        Self {
            source_path: String::new(),
            target_folder: String::new(),
            generate_env: true,
            env_path: String::new(),
            spec: None,
            base_http_files: Vec::new(),
            base_env_file: None,
            base_warnings: Vec::new(),
            base_endpoint_count: 0,
            plan: None,
            path_errors: HashMap::new(),
            general_errors: Vec::new(),
            error: None,
            picker: None,
            loader: None,
            pending_validate_at: None,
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
        !self.path_errors.is_empty() || !self.general_errors.is_empty()
    }

    pub fn can_import(&self) -> bool {
        self.loader.is_none()
            && self.pending_validate_at.is_none()
            && self.plan.is_some()
            && self.path_errors.is_empty()
            && self.general_errors.is_empty()
            && self.error.is_none()
    }

    fn apply_loaded_spec(
        &mut self,
        spec: OpenApiSpec,
        defaults: ImportOptions,
        plan: ImportPlan,
        workspace: &Workspace,
    ) {
        self.target_folder = defaults.target_folder.display().to_string();
        self.generate_env = defaults.generate_env;
        self.env_path = defaults.env_path.display().to_string();
        self.base_http_files.clear();
        self.base_env_file = None;
        for file in &plan.files {
            if file.is_env {
                self.base_env_file = Some(file.clone());
            } else {
                let file_name = file
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "default.http".into());
                self.base_http_files.push((file_name, file.clone()));
            }
        }
        self.base_warnings = plan.warnings.clone();
        self.base_endpoint_count = plan.endpoint_count;
        self.spec = Some(spec);
        self.error = None;
        self.plan = Some(plan);
        self.pending_validate_at = None;
        self.revalidate_collisions(workspace);
    }

    fn clear_loaded_state(&mut self, error: String) {
        self.spec = None;
        self.base_http_files.clear();
        self.base_env_file = None;
        self.base_warnings.clear();
        self.base_endpoint_count = 0;
        self.plan = None;
        self.path_errors.clear();
        self.general_errors.clear();
        self.pending_validate_at = None;
        self.error = Some(error);
    }

    /// Synchronously load a spec and compute the import plan (used by unit tests).
    #[cfg(test)]
    pub fn load_from_path(&mut self, path: &Path, workspace: &Workspace) {
        self.source_path = path.display().to_string();
        self.loader = None;
        match load_and_plan(path) {
            Ok((spec, defaults, plan)) => {
                self.apply_loaded_spec(spec, defaults, plan, workspace);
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
        self.pending_validate_at = None;
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        self.loader = Some(receiver);
        let spawn = std::thread::Builder::new()
            .name("posterman-openapi".into())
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
            Ok(Ok((spec, defaults, plan))) => {
                self.loader = None;
                self.apply_loaded_spec(spec, defaults, plan, workspace);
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
        let Some(spec) = &self.spec else {
            self.plan = None;
            self.path_errors.clear();
            self.general_errors.clear();
            return false;
        };
        let target_folder = PathBuf::from(self.target_folder.trim());
        if target_folder.as_os_str().is_empty() {
            self.plan = None;
            self.path_errors.clear();
            self.general_errors.clear();
            self.error = Some("Enter a target folder path".into());
            return false;
        }
        let env_path = PathBuf::from(self.env_path.trim());
        if self.generate_env && env_path.as_os_str().is_empty() {
            self.plan = None;
            self.path_errors.clear();
            self.general_errors.clear();
            self.error = Some("Enter an environment file path".into());
            return false;
        }

        let mut files =
            Vec::with_capacity(self.base_http_files.len() + usize::from(self.generate_env));
        for (file_name, base_file) in &self.base_http_files {
            let mut file = base_file.clone();
            file.path = target_folder.join(file_name);
            files.push(file);
        }
        if self.generate_env
            && let Some(base_env) = &self.base_env_file
        {
            let mut env_file = base_env.clone();
            env_file.path = env_path;
            files.push(env_file);
        }

        self.error = None;
        self.plan = Some(ImportPlan {
            title: spec.title.clone(),
            version: spec.version.clone(),
            endpoint_count: self.base_endpoint_count,
            files,
            warnings: self.base_warnings.clone(),
        });
        true
    }

    fn revalidate_collisions(&mut self, workspace: &Workspace) {
        self.path_errors.clear();
        self.general_errors.clear();
        if let Some(plan) = &self.plan {
            for (path, message) in workspace.validate_import_plan(plan) {
                if path.as_os_str().is_empty() {
                    self.general_errors.push(message);
                } else {
                    self.path_errors.insert(path, message);
                }
            }
        }
    }

    pub fn recompute_plan(&mut self, workspace: &Workspace) {
        self.pending_validate_at = None;
        if self.retarget_plan_paths() {
            self.revalidate_collisions(workspace);
        }
    }

    fn start_file_picker(&mut self, ctx: &egui::Context, initial_dir: Option<PathBuf>) {
        if self.picker.is_some()
            || IMPORT_PICKER_OPEN
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        self.picker = Some(receiver);
        let spawn = std::thread::Builder::new()
            .name("posterman-rfd".into())
            .spawn(move || {
                let _guard = PickerGuard;
                let mut dialog = rfd::FileDialog::new()
                    .set_title("Import OpenAPI specification")
                    .add_filter("OpenAPI", &["yaml", "yml", "json"]);
                if let Some(dir) = initial_dir {
                    dialog = dialog.set_directory(dir);
                }
                let _ = sender.send(dialog.pick_file());
                ctx.request_repaint();
            });
        if spawn.is_err() {
            IMPORT_PICKER_OPEN.store(false, Ordering::Release);
            self.picker = None;
        }
    }

    fn poll_file_picker(&mut self, ctx: &egui::Context) {
        let Some(receiver) = &self.picker else {
            return;
        };
        match receiver.try_recv() {
            Ok(picked) => {
                self.picker = None;
                if let Some(path) = picked {
                    self.start_load_from_path(ctx, path);
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.picker = None;
                self.error = Some("The file picker stopped unexpectedly".into());
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, workspace: &Workspace) -> Option<ImportAction> {
        self.poll_file_picker(ctx);
        self.poll_loader(workspace);

        let now = ctx.input(|i| i.time);
        if let Some(validate_at) = self.pending_validate_at {
            if now >= validate_at {
                self.pending_validate_at = None;
                self.revalidate_collisions(workspace);
            } else {
                ctx.request_repaint_after(Duration::from_secs_f64((validate_at - now).max(0.02)));
            }
        }

        let escape =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));

        let mut action = None;
        let p = crate::theme::Palette::of(ctx);
        let modal = egui::Modal::new(egui::Id::new("openapi_import"))
            .frame(crate::theme::modal_frame(&p))
            .show(ctx, |ui| {
                let width = 560.0_f32.min(ctx.content_rect().width() - 40.0).max(300.0);
                ui.set_width(width);
                crate::theme::modal_header(ui, "Import OpenAPI specification", false, &p);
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
                let picker_busy = self.picker.is_some() || IMPORT_PICKER_OPEN.load(Ordering::Acquire);
                let mut should_load = false;
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Spec file:").color(p.weak));
                    let response = ui.add_enabled(
                        !loading,
                        egui::TextEdit::singleline(&mut self.source_path)
                            .id_salt("openapi_source_path")
                            .hint_text("/path/to/openapi.yaml")
                            .desired_width((width - 230.0).max(140.0)),
                    );
                    if self.focus_source {
                        response.request_focus();
                        self.focus_source = false;
                    }
                    if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        should_load = true;
                    }
                    if ui
                        .add_enabled(
                            !loading && !picker_busy,
                            egui::Button::new("Browse…").small(),
                        )
                        .clicked()
                    {
                        self.start_file_picker(ctx, workspace.root().map(Path::to_path_buf));
                    }
                    if ui
                        .add_enabled(!loading, crate::theme::primary(&p, "Load"))
                        .clicked()
                    {
                        should_load = true;
                    }
                });
                if should_load && !loading {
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

                if self.spec.is_some() && !loading {
                    ui.add_space(8.0);
                    let mut text_changed = false;
                    let mut toggle_changed = false;
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Target folder:").color(p.weak));
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.target_folder)
                                .id_salt("openapi_target_folder")
                                .desired_width(f32::INFINITY),
                        );
                        text_changed |= resp.changed();
                    });
                    ui.horizontal(|ui| {
                        toggle_changed |= ui
                            .checkbox(&mut self.generate_env, "Generate environment file:")
                            .changed();
                        let resp = ui.add_enabled(
                            self.generate_env,
                            egui::TextEdit::singleline(&mut self.env_path)
                                .id_salt("openapi_env_path")
                                .desired_width(f32::INFINITY),
                        );
                        text_changed |= resp.changed();
                    });
                    if toggle_changed {
                        self.recompute_plan(workspace);
                    } else if text_changed && self.retarget_plan_paths() {
                        self.pending_validate_at = Some(now + VALIDATE_DEBOUNCE_SECS);
                        ctx.request_repaint_after(Duration::from_secs_f64(VALIDATE_DEBOUNCE_SECS));
                    }
                }

                if !loading
                    && let Some(plan) = &self.plan
                {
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

                    egui::ScrollArea::vertical()
                        .id_salt("openapi_preview_list")
                        .max_height(200.0)
                        .show(ui, |ui| {
                            for file in &plan.files {
                                let err = self.path_errors.get(&file.path);
                                ui.horizontal(|ui| {
                                    let label = if file.is_env {
                                        format!("{}  (environment)", file.path.display())
                                    } else {
                                        let noun = if file.endpoint_count == 1 {
                                            "endpoint"
                                        } else {
                                            "endpoints"
                                        };
                                        format!(
                                            "{}  ({} {noun})",
                                            file.path.display(),
                                            file.endpoint_count
                                        )
                                    };
                                    ui.label(
                                        egui::RichText::new(label)
                                            .monospace()
                                            .color(if err.is_some() {
                                                p.danger
                                            } else {
                                                p.text
                                            }),
                                    );
                                });
                                if let Some(err) = err {
                                    ui.colored_label(
                                        p.danger,
                                        format!("  \u{21b3} {err}"),
                                    );
                                }
                            }
                        });

                    if !plan.warnings.is_empty() {
                        ui.add_space(6.0);
                        egui::CollapsingHeader::new(format!(
                            "Warnings ({})",
                            plan.warnings.len()
                        ))
                        .default_open(false)
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("openapi_warnings_list")
                                .max_height(100.0)
                                .show(ui, |ui| {
                                    for warning in &plan.warnings {
                                        ui.label(
                                            egui::RichText::new(format!("\u{2022} {warning}"))
                                                .small()
                                                .color(p.warning),
                                        );
                                    }
                                });
                        });
                    }
                }

                for err in &self.general_errors {
                    ui.colored_label(p.danger, err);
                }
                if let Some(error) = &self.error {
                    ui.add_space(4.0);
                    ui.colored_label(p.danger, error);
                }

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        self.picker = None;
                        self.loader = None;
                        action = Some(ImportAction::Cancel);
                    }
                    let can_import = self.can_import();
                    if ui
                        .add_enabled(can_import, crate::theme::primary(&p, "Import"))
                        .clicked()
                        && let Some(plan) = self.plan.take()
                    {
                        action = Some(ImportAction::Import(plan));
                    }
                });
            });

        if escape || modal.should_close() {
            self.picker = None;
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
    Ok((spec, defaults, plan))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn key_input(key: egui::Key) -> egui::RawInput {
        egui::RawInput {
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        }
    }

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
