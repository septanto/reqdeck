use crate::import_ui::{
    DebouncedCollisionState, NativeFilePicker, PollPicker, SourceFileRowConfig,
    show_destination_fields, show_import_footer, show_plan_preview_list, show_source_file_row,
    show_warnings_section,
};
use eframe::egui;
use reqdeck_core::{
    fs_safe,
    postman::{
        self, PlannedFileKind, PostmanCollection, PostmanEnvironment, PostmanImportOptions,
        PostmanImportPlan,
    },
    workspace::Workspace,
};
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickerTarget {
    Collection,
    Environment,
}

enum LoadResult {
    Collection(Result<PostmanCollection, String>),
    Environment(Result<PostmanEnvironment, String>),
}

pub enum PostmanImportAction {
    Import(PostmanImportPlan),
    Cancel,
}

pub struct PostmanImportDialog {
    pub source_path: String,
    pub env_source_path: String,
    pub target_folder: String,
    pub generate_env: bool,
    pub env_path: String,
    pub blank_secrets: bool,
    pub generate_scripts: bool,
    collection: Option<PostmanCollection>,
    environment: Option<PostmanEnvironment>,
    /// Cached rendered plan so changing `target_folder` or `env_path` only retargets paths.
    base_plan: Option<PostmanImportPlan>,
    plan: Option<PostmanImportPlan>,
    collisions: DebouncedCollisionState,
    pub error: Option<String>,
    picker: NativeFilePicker<PickerTarget>,
    loader: Option<mpsc::Receiver<LoadResult>>,
    focus_source: bool,
}

impl PostmanImportDialog {
    pub fn new() -> Self {
        Self {
            source_path: String::new(),
            env_source_path: String::new(),
            target_folder: String::new(),
            generate_env: false,
            env_path: String::new(),
            blank_secrets: true,
            generate_scripts: false,
            collection: None,
            environment: None,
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
    pub fn plan(&self) -> Option<&PostmanImportPlan> {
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

    fn current_options(&self) -> PostmanImportOptions {
        PostmanImportOptions {
            target_folder: PathBuf::from(self.target_folder.trim()),
            generate_env: self.generate_env,
            env_path: PathBuf::from(self.env_path.trim()),
            blank_secrets: self.blank_secrets,
            generate_scripts: self.generate_scripts,
        }
    }

    fn apply_loaded_collection(&mut self, collection: PostmanCollection, workspace: &Workspace) {
        let defaults = postman::default_options(&collection, self.environment.as_ref());
        self.target_folder = fs_safe::format_posix_path(&defaults.target_folder);
        self.generate_env = defaults.generate_env;
        self.env_path = fs_safe::format_posix_path(&defaults.env_path);
        self.blank_secrets = defaults.blank_secrets;
        self.generate_scripts = defaults.generate_scripts;
        self.collection = Some(collection);
        self.error = None;
        self.recompute_plan(workspace);
    }

    fn apply_loaded_environment(&mut self, env_doc: PostmanEnvironment, workspace: &Workspace) {
        let env_slug = env_doc.default_slug.clone();
        self.environment = Some(env_doc);
        self.generate_env = true;
        self.env_path = format!("env/{env_slug}.env");
        self.error = None;
        if self.collection.is_some() {
            self.recompute_plan(workspace);
        }
    }

    fn clear_environment(&mut self, workspace: &Workspace) {
        self.env_source_path.clear();
        self.environment = None;
        self.error = None;
        if let Some(collection) = &self.collection {
            self.generate_env = collection.has_variables();
            self.env_path = format!("env/{}.env", collection.default_slug);
            self.recompute_plan(workspace);
        }
    }

    /// Synchronously load a Postman collection from disk (used by unit tests).
    #[cfg(test)]
    pub fn load_collection_from_path(&mut self, path: &Path, workspace: &Workspace) {
        self.source_path = path.display().to_string();
        self.loader = None;
        match postman::load_collection(path) {
            Ok(collection) => self.apply_loaded_collection(collection, workspace),
            Err(err) => {
                self.collection = None;
                self.base_plan = None;
                self.plan = None;
                self.collisions.clear_all();
                self.error = Some(format!("{err:#}"));
            }
        }
    }

    /// Synchronously load a Postman environment from disk (used by unit tests).
    #[cfg(test)]
    pub fn load_environment_from_path(&mut self, path: &Path, workspace: &Workspace) {
        self.env_source_path = path.display().to_string();
        self.loader = None;
        match postman::load_environment(path) {
            Ok(env_doc) => self.apply_loaded_environment(env_doc, workspace),
            Err(err) => {
                self.error = Some(format!("{err:#}"));
            }
        }
    }

    fn start_load_collection(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.source_path = path.display().to_string();
        self.error = None;
        self.collisions.cancel_pending();
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        self.loader = Some(receiver);
        let spawn = std::thread::Builder::new()
            .name("reqdeck-postman".into())
            .spawn(move || {
                let res = postman::load_collection(&path).map_err(|err| format!("{err:#}"));
                let _ = sender.send(LoadResult::Collection(res));
                ctx.request_repaint();
            });
        if let Err(err) = spawn {
            self.loader = None;
            self.error = Some(format!("Could not start Postman loader: {err}"));
        }
    }

    fn start_load_environment(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.env_source_path = path.display().to_string();
        self.error = None;
        self.collisions.cancel_pending();
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        self.loader = Some(receiver);
        let spawn = std::thread::Builder::new()
            .name("reqdeck-postman-env".into())
            .spawn(move || {
                let res = postman::load_environment(&path).map_err(|err| format!("{err:#}"));
                let _ = sender.send(LoadResult::Environment(res));
                ctx.request_repaint();
            });
        if let Err(err) = spawn {
            self.loader = None;
            self.error = Some(format!("Could not start Postman environment loader: {err}"));
        }
    }

    fn poll_loader(&mut self, workspace: &Workspace) {
        let Some(receiver) = &self.loader else {
            return;
        };
        match receiver.try_recv() {
            Ok(LoadResult::Collection(Ok(collection))) => {
                self.loader = None;
                self.apply_loaded_collection(collection, workspace);
            }
            Ok(LoadResult::Collection(Err(err))) => {
                self.loader = None;
                self.collection = None;
                self.base_plan = None;
                self.plan = None;
                self.collisions.clear_all();
                self.error = Some(err);
            }
            Ok(LoadResult::Environment(Ok(env_doc))) => {
                self.loader = None;
                self.apply_loaded_environment(env_doc, workspace);
            }
            Ok(LoadResult::Environment(Err(err))) => {
                self.loader = None;
                self.error = Some(err);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.loader = None;
                self.error = Some("Postman loader stopped unexpectedly".into());
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    fn rebuild_plan_without_collision_check(&mut self) -> bool {
        let Some(collection) = &self.collection else {
            self.base_plan = None;
            self.plan = None;
            self.collisions.clear_all();
            return false;
        };
        let options = self.current_options();
        match postman::plan_import(collection, self.environment.as_ref(), &options) {
            Ok(plan) => {
                self.collisions.clear_plan_error();
                self.base_plan = Some(plan.clone());
                self.plan = Some(plan);
                true
            }
            Err(err) => {
                self.base_plan = None;
                self.plan = None;
                self.collisions.set_plan_error(err.to_string());
                false
            }
        }
    }

    fn retarget_plan_paths(&mut self) -> bool {
        let Some(base_plan) = &self.base_plan else {
            return self.rebuild_plan_without_collision_check();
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
                .apply_validation(workspace.validate_postman_import_plan(plan));
        } else {
            self.collisions.clear_collisions();
        }
    }

    pub fn recompute_plan(&mut self, workspace: &Workspace) {
        self.collisions.cancel_pending();
        if self.rebuild_plan_without_collision_check() {
            self.revalidate_collisions(workspace);
        }
    }

    fn start_file_picker(
        &mut self,
        ctx: &egui::Context,
        target: PickerTarget,
        initial_dir: Option<PathBuf>,
    ) {
        let title = match target {
            PickerTarget::Collection => "Import Postman Collection (v2.1 JSON)",
            PickerTarget::Environment => "Select Postman Environment (JSON)",
        };
        if let Err(err) = self.picker.start(ctx, target, "reqdeck-rfd", move || {
            let mut dialog = rfd::FileDialog::new()
                .set_title(title)
                .add_filter("Postman JSON", &["json"]);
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
            PollPicker::Picked(PickerTarget::Collection, Some(path)) => {
                self.start_load_collection(ctx, path);
            }
            PollPicker::Picked(PickerTarget::Environment, Some(path)) => {
                self.start_load_environment(ctx, path);
            }
            PollPicker::Picked(_, None) | PollPicker::Idle => {}
            PollPicker::Disconnected => {
                self.error = Some("The file picker stopped unexpectedly".into());
            }
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        workspace: &Workspace,
    ) -> Option<PostmanImportAction> {
        self.poll_file_picker(ctx);
        self.poll_loader(workspace);

        let now = ctx.input(|i| i.time);
        if self.collisions.poll_due(ctx, now) {
            self.revalidate_collisions(workspace);
        }

        let mut action = None;
        let (_, should_close) = crate::theme::show_modal(
            ctx,
            "postman_import",
            580.0,
            340.0,
            "Import Postman Collection",
            false,
            |ui, p| {
                let width = ui.available_width();
                ui.label(
                    egui::RichText::new(
                        "Postman Collection v2.1 (.json) with optional Environment (.json). Existing files are never overwritten.",
                    )
                    .small()
                    .color(p.weak),
                );
                ui.add_space(6.0);

                let loading = self.loader.is_some();
                let picker_busy = self.picker.is_busy();

                // Collection file row
                let col_row = show_source_file_row(
                    ui,
                    &mut self.source_path,
                    Some(&mut self.focus_source),
                    SourceFileRowConfig {
                        label: "Collection:",
                        id_salt: "postman_collection_path",
                        hint: "/path/to/collection.postman_collection.json",
                        load_label: "Load",
                        load_primary: true,
                        input_width: (width - 235.0).max(140.0),
                        loading,
                        picker_busy,
                        show_clear: false,
                    },
                    p,
                );
                if col_row.browse {
                    self.start_file_picker(
                        ctx,
                        PickerTarget::Collection,
                        workspace.root().map(Path::to_path_buf),
                    );
                }
                if col_row.load && !loading {
                    let trimmed = self.source_path.trim().to_owned();
                    if trimmed.is_empty() {
                        self.error = Some("Enter a Postman collection file path".into());
                    } else {
                        self.start_load_collection(ctx, PathBuf::from(trimmed));
                    }
                }

                // Optional Postman Environment row
                let extra_btn_w = if self.environment.is_some() {
                    52.0
                } else {
                    0.0
                };
                let env_row = show_source_file_row(
                    ui,
                    &mut self.env_source_path,
                    None,
                    SourceFileRowConfig {
                        label: "Environment:",
                        id_salt: "postman_env_source_path",
                        hint: "Optional /path/to/env.postman_environment.json",
                        load_label: "Load env",
                        load_primary: false,
                        input_width: (width - 245.0 - extra_btn_w).max(120.0),
                        loading,
                        picker_busy,
                        show_clear: self.environment.is_some(),
                    },
                    p,
                );
                if env_row.browse {
                    self.start_file_picker(
                        ctx,
                        PickerTarget::Environment,
                        workspace.root().map(Path::to_path_buf),
                    );
                }
                if env_row.load && !loading {
                    let trimmed = self.env_source_path.trim().to_owned();
                    if trimmed.is_empty() {
                        self.clear_environment(workspace);
                    } else {
                        self.start_load_environment(ctx, PathBuf::from(trimmed));
                    }
                }
                if env_row.clear && !loading {
                    self.clear_environment(workspace);
                }

                if loading {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(egui::RichText::new("Loading Postman JSON…").color(p.weak));
                    });
                }

                if let Some(collection) = &self.collection
                    && !loading
                {
                    let has_scripts = collection.has_scripts();
                    ui.add_space(8.0);
                    let (text_changed, mut toggle_changed) = show_destination_fields(
                        ui,
                        &mut self.target_folder,
                        &mut self.generate_env,
                        &mut self.env_path,
                        "postman_target_folder",
                        "postman_env_path",
                        p,
                    );
                    ui.horizontal_wrapped(|ui| {
                        toggle_changed |= ui
                            .checkbox(
                                &mut self.blank_secrets,
                                "Blank secret-named values (recommended)",
                            )
                            .changed();
                        if has_scripts {
                            toggle_changed |= ui
                                .checkbox(
                                    &mut self.generate_scripts,
                                    "Generate commented .http.js script stubs",
                                )
                                .changed();
                        }
                    });
                    if toggle_changed {
                        self.recompute_plan(workspace);
                    } else if text_changed && self.retarget_plan_paths() {
                        self.collisions.schedule(ctx, now);
                    }
                }

                if !loading && let Some(plan) = &self.plan {
                    ui.add_space(8.0);
                    ui.separator();
                    let req_noun = if plan.request_count == 1 {
                        "request"
                    } else {
                        "requests"
                    };
                    let header = match &plan.environment_name {
                        Some(env_name) => format!(
                            "{} (+ {env_name}) · {} {req_noun} → {} files",
                            plan.title,
                            plan.request_count,
                            plan.files.len()
                        ),
                        None => format!(
                            "{} · {} {req_noun} → {} files",
                            plan.title,
                            plan.request_count,
                            plan.files.len()
                        ),
                    };
                    ui.label(egui::RichText::new(header).strong().color(p.text));
                    ui.add_space(4.0);

                    show_plan_preview_list(
                        ui,
                        "postman_preview_list",
                        plan.files.iter().map(|file| {
                            let suffix = match file.kind {
                                PlannedFileKind::Env => "(environment)".to_owned(),
                                PlannedFileKind::Script => "(script stub)".to_owned(),
                                PlannedFileKind::Http => {
                                    let noun = if file.request_count == 1 {
                                        "request"
                                    } else {
                                        "requests"
                                    };
                                    format!("({} {noun})", file.request_count)
                                }
                            };
                            (file.path.as_path(), suffix)
                        }),
                        &self.collisions.path_errors,
                        p,
                    );
                    show_warnings_section(ui, "postman_warnings_list", &plan.warnings, 100.0, p);
                }

                self.collisions.show_errors(ui, self.error.as_deref(), p);

                let (cancel_clicked, import_clicked) =
                    show_import_footer(ui, self.can_import(), false, p);
                if cancel_clicked {
                    self.picker.cancel();
                    self.loader = None;
                    action = Some(PostmanImportAction::Cancel);
                } else if import_clicked && let Some(plan) = self.plan.clone() {
                    action = Some(PostmanImportAction::Import(plan));
                }
            },
        );

        if should_close {
            self.picker.cancel();
            self.loader = None;
            Some(PostmanImportAction::Cancel)
        } else {
            action
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::key_input;
    use std::fs;

    #[test]
    fn loads_collection_detects_collisions_and_escape_cancels() {
        let dir = tempfile::tempdir().unwrap();
        let col_path = dir.path().join("petstore.postman_collection.json");
        fs::write(
            &col_path,
            r#"{
              "info": {
                "name": "Petstore",
                "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
              },
              "item": [
                {
                  "name": "Pets",
                  "item": [
                    {
                      "name": "List pets",
                      "request": { "method": "GET", "url": "{{baseUrl}}/pets" }
                    }
                  ]
                }
              ]
            }"#,
        )
        .unwrap();
        let env_path = dir.path().join("dev.postman_environment.json");
        fs::write(
            &env_path,
            r#"{"name":"Dev","values":[{"key":"baseUrl","value":"https://api.test","enabled":true}]}"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();

        let mut dialog = PostmanImportDialog::new();
        assert!(!dialog.can_import());

        dialog.load_collection_from_path(&col_path, &ws);
        assert!(dialog.can_import());
        assert_eq!(dialog.plan().unwrap().request_count, 1);

        dialog.load_environment_from_path(&env_path, &ws);
        assert!(dialog.can_import());
        assert_eq!(dialog.env_path, "env/dev.env");

        // Retargeting updates paths without clearing an unrelated env load error.
        let bad_env = dir.path().join("bad.postman_environment.json");
        fs::write(&bad_env, "not json").unwrap();
        dialog.load_environment_from_path(&bad_env, &ws);
        assert!(!dialog.can_import());
        dialog.target_folder = "renamed".into();
        assert!(dialog.retarget_plan_paths());
        assert!(dialog.error.is_some());
        assert!(!dialog.can_import());
        assert_eq!(
            dialog.plan().unwrap().files[0].path,
            Path::new("renamed/pets.http")
        );
        dialog.clear_environment(&ws);
        assert!(dialog.error.is_none());
        dialog.target_folder = "petstore".into();
        dialog.recompute_plan(&ws);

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
                Some(PostmanImportAction::Cancel)
            ));
        })
        .textures_delta
        .clear();
    }
}
