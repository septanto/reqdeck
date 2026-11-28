use eframe::egui;
use posterman_core::{
    openapi::{self, ImportOptions, ImportPlan, OpenApiSpec},
    workspace::Workspace,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc,
};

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
    plan: Option<ImportPlan>,
    path_errors: HashMap<PathBuf, String>,
    general_errors: Vec<String>,
    pub error: Option<String>,
    picker: Option<mpsc::Receiver<Option<PathBuf>>>,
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
            plan: None,
            path_errors: HashMap::new(),
            general_errors: Vec::new(),
            error: None,
            picker: None,
            focus_source: true,
        }
    }

    #[cfg(test)]
    pub fn plan(&self) -> Option<&ImportPlan> {
        self.plan.as_ref()
    }

    #[cfg(test)]
    pub fn has_collisions(&self) -> bool {
        !self.path_errors.is_empty() || !self.general_errors.is_empty()
    }

    pub fn can_import(&self) -> bool {
        self.plan.is_some()
            && self.path_errors.is_empty()
            && self.general_errors.is_empty()
            && self.error.is_none()
    }

    pub fn load_from_path(&mut self, path: &Path, workspace: &Workspace) {
        self.source_path = path.display().to_string();
        match openapi::load_spec(path) {
            Ok(spec) => {
                let defaults = openapi::default_options(&spec);
                self.target_folder = defaults.target_folder.display().to_string();
                self.generate_env = defaults.generate_env;
                self.env_path = defaults.env_path.display().to_string();
                self.spec = Some(spec);
                self.error = None;
                self.recompute_plan(workspace);
            }
            Err(err) => {
                self.spec = None;
                self.plan = None;
                self.path_errors.clear();
                self.general_errors.clear();
                self.error = Some(format!("{err:#}"));
            }
        }
    }

    pub fn recompute_plan(&mut self, workspace: &Workspace) {
        let Some(spec) = &self.spec else {
            self.plan = None;
            self.path_errors.clear();
            self.general_errors.clear();
            return;
        };
        let options = ImportOptions {
            target_folder: PathBuf::from(self.target_folder.trim()),
            generate_env: self.generate_env,
            env_path: PathBuf::from(self.env_path.trim()),
        };
        match openapi::plan_import(spec, &options) {
            Ok(plan) => {
                self.error = None;
                self.path_errors.clear();
                self.general_errors.clear();
                for (path, message) in workspace.validate_import_plan(&plan) {
                    if path.as_os_str().is_empty() {
                        self.general_errors.push(message);
                    } else {
                        self.path_errors.insert(path, message);
                    }
                }
                self.plan = Some(plan);
            }
            Err(err) => {
                self.plan = None;
                self.path_errors.clear();
                self.general_errors.clear();
                self.error = Some(format!("{err:#}"));
            }
        }
    }

    fn start_file_picker(&mut self, ctx: &egui::Context, initial_dir: Option<PathBuf>) {
        if self.picker.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        self.picker = Some(receiver);
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new()
                .set_title("Import OpenAPI specification")
                .add_filter("OpenAPI", &["yaml", "yml", "json"]);
            if let Some(dir) = initial_dir {
                dialog = dialog.set_directory(dir);
            }
            let _ = sender.send(dialog.pick_file());
            ctx.request_repaint();
        });
    }

    fn poll_file_picker(&mut self, workspace: &Workspace) {
        let Some(receiver) = &self.picker else {
            return;
        };
        match receiver.try_recv() {
            Ok(picked) => {
                self.picker = None;
                if let Some(path) = picked {
                    self.load_from_path(&path, workspace);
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
        self.poll_file_picker(workspace);

        let escape =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));

        let mut action = None;
        let p = crate::theme::Palette::of(ctx);
        let modal = egui::Modal::new(egui::Id::new("openapi_import"))
            .frame(crate::theme::modal_frame(&p))
            .show(ctx, |ui| {
                let width = 560.0_f32.min(ctx.content_rect().width() - 40.0).max(300.0);
                ui.set_width(width);
                crate::theme::section(ui, "Import OpenAPI specification");
                ui.label(
                    egui::RichText::new(
                        "OpenAPI 3.0 / 3.1 (.yaml, .yml, or .json). Existing files are never overwritten.",
                    )
                    .small()
                    .color(p.weak),
                );
                ui.add_space(6.0);

                // Source file row
                let mut should_load = false;
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Spec file:").color(p.weak));
                    let response = ui.add(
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
                            self.picker.is_none(),
                            egui::Button::new("Browse…").small(),
                        )
                        .clicked()
                    {
                        self.start_file_picker(ctx, workspace.root().map(Path::to_path_buf));
                    }
                    if ui.add(crate::theme::primary(&p, "Load")).clicked() {
                        should_load = true;
                    }
                });
                if should_load {
                    let trimmed = self.source_path.trim().to_owned();
                    if trimmed.is_empty() {
                        self.error = Some("Enter an OpenAPI specification file path".into());
                    } else {
                        self.load_from_path(Path::new(&trimmed), workspace);
                    }
                }

                if self.spec.is_some() {
                    ui.add_space(8.0);
                    let mut options_changed = false;
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Target folder:").color(p.weak));
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.target_folder)
                                .id_salt("openapi_target_folder")
                                .desired_width(f32::INFINITY),
                        );
                        options_changed |= resp.changed();
                    });
                    ui.horizontal(|ui| {
                        options_changed |= ui
                            .checkbox(&mut self.generate_env, "Generate environment file:")
                            .changed();
                        let resp = ui.add_enabled(
                            self.generate_env,
                            egui::TextEdit::singleline(&mut self.env_path)
                                .id_salt("openapi_env_path")
                                .desired_width(f32::INFINITY),
                        );
                        options_changed |= resp.changed();
                    });
                    if options_changed {
                        self.recompute_plan(workspace);
                    }
                }

                if let Some(plan) = &self.plan {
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
                        action = Some(ImportAction::Cancel);
                    }
                    let can_import = self.can_import();
                    if ui
                        .add_enabled(can_import, crate::theme::primary(&p, "Import"))
                        .clicked()
                        && let Some(plan) = self.plan.clone()
                    {
                        action = Some(ImportAction::Import(plan));
                    }
                });
            });

        if escape || modal.should_close() {
            Some(ImportAction::Cancel)
        } else {
            action
        }
    }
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
