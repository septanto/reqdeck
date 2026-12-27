use eframe::egui;
use reqdeck_core::{
    postman::{
        self, PlannedFileKind, PostmanCollection, PostmanEnvironment, PostmanImportOptions,
        PostmanImportPlan,
    },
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

static POSTMAN_PICKER_OPEN: AtomicBool = AtomicBool::new(false);

struct PickerGuard;
impl Drop for PickerGuard {
    fn drop(&mut self) {
        POSTMAN_PICKER_OPEN.store(false, Ordering::Release);
    }
}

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
    path_errors: HashMap<PathBuf, String>,
    general_errors: Vec<String>,
    pub error: Option<String>,
    plan_error: Option<String>,
    picker: Option<(PickerTarget, mpsc::Receiver<Option<PathBuf>>)>,
    loader: Option<mpsc::Receiver<LoadResult>>,
    pending_validate_at: Option<f64>,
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
            path_errors: HashMap::new(),
            general_errors: Vec::new(),
            error: None,
            plan_error: None,
            picker: None,
            loader: None,
            pending_validate_at: None,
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
        !self.path_errors.is_empty() || !self.general_errors.is_empty()
    }

    pub fn can_import(&self) -> bool {
        self.loader.is_none()
            && self.pending_validate_at.is_none()
            && self.plan.is_some()
            && self.path_errors.is_empty()
            && self.general_errors.is_empty()
            && self.error.is_none()
            && self.plan_error.is_none()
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
        self.target_folder = defaults.target_folder.display().to_string();
        self.generate_env = defaults.generate_env;
        self.env_path = defaults.env_path.display().to_string();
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
        self.env_path = PathBuf::from("env")
            .join(format!("{env_slug}.env"))
            .display()
            .to_string();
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
            self.env_path = PathBuf::from("env")
                .join(format!("{}.env", collection.default_slug))
                .display()
                .to_string();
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
                self.path_errors.clear();
                self.general_errors.clear();
                self.plan_error = None;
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
        self.pending_validate_at = None;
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
        self.pending_validate_at = None;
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
                self.path_errors.clear();
                self.general_errors.clear();
                self.plan_error = None;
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
            self.path_errors.clear();
            self.general_errors.clear();
            self.plan_error = None;
            return false;
        };
        let options = self.current_options();
        match postman::plan_import(collection, self.environment.as_ref(), &options) {
            Ok(plan) => {
                self.plan_error = None;
                self.base_plan = Some(plan.clone());
                self.plan = Some(plan);
                true
            }
            Err(err) => {
                self.base_plan = None;
                self.plan = None;
                self.path_errors.clear();
                self.general_errors.clear();
                self.plan_error = Some(err.to_string());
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
                self.plan_error = None;
                self.plan = Some(plan);
                true
            }
            Err(err) => {
                self.plan = None;
                self.path_errors.clear();
                self.general_errors.clear();
                self.plan_error = Some(err.to_string());
                false
            }
        }
    }

    fn revalidate_collisions(&mut self, workspace: &Workspace) {
        self.path_errors.clear();
        self.general_errors.clear();
        if let Some(plan) = &self.plan {
            for (path, message) in workspace.validate_postman_import_plan(plan) {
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
        if self.picker.is_some()
            || POSTMAN_PICKER_OPEN
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        self.picker = Some((target, receiver));
        let title = match target {
            PickerTarget::Collection => "Import Postman Collection (v2.1 JSON)",
            PickerTarget::Environment => "Select Postman Environment (JSON)",
        };
        let spawn = std::thread::Builder::new()
            .name("reqdeck-rfd".into())
            .spawn(move || {
                let _guard = PickerGuard;
                let mut dialog = rfd::FileDialog::new()
                    .set_title(title)
                    .add_filter("Postman JSON", &["json"]);
                if let Some(dir) = initial_dir {
                    dialog = dialog.set_directory(dir);
                }
                let _ = sender.send(dialog.pick_file());
                ctx.request_repaint();
            });
        if spawn.is_err() {
            POSTMAN_PICKER_OPEN.store(false, Ordering::Release);
            self.picker = None;
        }
    }

    fn poll_file_picker(&mut self, ctx: &egui::Context) {
        let Some((target, receiver)) = &self.picker else {
            return;
        };
        let target = *target;
        match receiver.try_recv() {
            Ok(picked) => {
                self.picker = None;
                if let Some(path) = picked {
                    match target {
                        PickerTarget::Collection => self.start_load_collection(ctx, path),
                        PickerTarget::Environment => self.start_load_environment(ctx, path),
                    }
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.picker = None;
                self.error = Some("The file picker stopped unexpectedly".into());
            }
            Err(mpsc::TryRecvError::Empty) => {}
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
        if let Some(validate_at) = self.pending_validate_at {
            if now >= validate_at {
                self.pending_validate_at = None;
                self.revalidate_collisions(workspace);
            } else {
                ctx.request_repaint_after(Duration::from_secs_f64((validate_at - now).max(0.02)));
            }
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
                let picker_busy =
                    self.picker.is_some() || POSTMAN_PICKER_OPEN.load(Ordering::Acquire);

                // Collection file row
                let mut should_load_collection = false;
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Collection:").color(p.weak));
                    let response = ui.add_enabled(
                        !loading,
                        egui::TextEdit::singleline(&mut self.source_path)
                            .id_salt("postman_collection_path")
                            .hint_text("/path/to/collection.postman_collection.json")
                            .desired_width((width - 235.0).max(140.0)),
                    );
                    if self.focus_source {
                        response.request_focus();
                        self.focus_source = false;
                    }
                    if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        should_load_collection = true;
                    }
                    if ui
                        .add_enabled(
                            !loading && !picker_busy,
                            egui::Button::new("Browse…").small(),
                        )
                        .clicked()
                    {
                        self.start_file_picker(
                            ctx,
                            PickerTarget::Collection,
                            workspace.root().map(Path::to_path_buf),
                        );
                    }
                    if ui
                        .add_enabled(!loading, crate::theme::primary(p, "Load"))
                        .clicked()
                    {
                        should_load_collection = true;
                    }
                });
                if should_load_collection && !loading {
                    let trimmed = self.source_path.trim().to_owned();
                    if trimmed.is_empty() {
                        self.error = Some("Enter a Postman collection file path".into());
                    } else {
                        self.start_load_collection(ctx, PathBuf::from(trimmed));
                    }
                }

                // Optional Postman Environment row
                let mut should_load_env = false;
                let mut should_clear_env = false;
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Environment:").color(p.weak));
                    let extra_btn_w = if self.environment.is_some() {
                        52.0
                    } else {
                        0.0
                    };
                    let response = ui.add_enabled(
                        !loading,
                        egui::TextEdit::singleline(&mut self.env_source_path)
                            .id_salt("postman_env_source_path")
                            .hint_text("Optional /path/to/env.postman_environment.json")
                            .desired_width((width - 245.0 - extra_btn_w).max(120.0)),
                    );
                    if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        should_load_env = true;
                    }
                    if ui
                        .add_enabled(
                            !loading && !picker_busy,
                            egui::Button::new("Browse…").small(),
                        )
                        .clicked()
                    {
                        self.start_file_picker(
                            ctx,
                            PickerTarget::Environment,
                            workspace.root().map(Path::to_path_buf),
                        );
                    }
                    if ui
                        .add_enabled(!loading, egui::Button::new("Load env").small())
                        .clicked()
                    {
                        should_load_env = true;
                    }
                    if self.environment.is_some()
                        && ui
                            .add_enabled(!loading, egui::Button::new("Clear").small())
                            .clicked()
                    {
                        should_clear_env = true;
                    }
                });
                if should_load_env && !loading {
                    let trimmed = self.env_source_path.trim().to_owned();
                    if trimmed.is_empty() {
                        self.clear_environment(workspace);
                    } else {
                        self.start_load_environment(ctx, PathBuf::from(trimmed));
                    }
                }
                if should_clear_env && !loading {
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
                    let mut text_changed = false;
                    let mut toggle_changed = false;
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Target folder:").color(p.weak));
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.target_folder)
                                .id_salt("postman_target_folder")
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
                                .id_salt("postman_env_path")
                                .desired_width(f32::INFINITY),
                        );
                        text_changed |= resp.changed();
                    });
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
                        self.pending_validate_at = Some(now + VALIDATE_DEBOUNCE_SECS);
                        ctx.request_repaint_after(Duration::from_secs_f64(VALIDATE_DEBOUNCE_SECS));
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

                    egui::ScrollArea::vertical()
                        .id_salt("postman_preview_list")
                        .max_height(200.0)
                        .show(ui, |ui| {
                            for file in &plan.files {
                                let err = self.path_errors.get(&file.path);
                                ui.horizontal(|ui| {
                                    let label = match file.kind {
                                        PlannedFileKind::Env => {
                                            format!("{}  (environment)", file.path.display())
                                        }
                                        PlannedFileKind::Script => {
                                            format!("{}  (script stub)", file.path.display())
                                        }
                                        PlannedFileKind::Http => {
                                            let noun = if file.request_count == 1 {
                                                "request"
                                            } else {
                                                "requests"
                                            };
                                            format!(
                                                "{}  ({} {noun})",
                                                file.path.display(),
                                                file.request_count
                                            )
                                        }
                                    };
                                    ui.label(
                                        egui::RichText::new(label)
                                            .monospace()
                                            .color(if err.is_some() { p.danger } else { p.text }),
                                    );
                                });
                                if let Some(err) = err {
                                    ui.colored_label(p.danger, format!("  \u{21b3} {err}"));
                                }
                            }
                        });

                    if !plan.warnings.is_empty() {
                        ui.add_space(6.0);
                        egui::CollapsingHeader::new(format!("Warnings ({})", plan.warnings.len()))
                            .default_open(false)
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("postman_warnings_list")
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
                if let Some(error) = &self.plan_error {
                    ui.add_space(4.0);
                    ui.colored_label(p.danger, error);
                }

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        self.picker = None;
                        self.loader = None;
                        action = Some(PostmanImportAction::Cancel);
                    }
                    let can_import = self.can_import();
                    if ui
                        .add_enabled(can_import, crate::theme::primary(p, "Import"))
                        .clicked()
                        && let Some(plan) = self.plan.take()
                    {
                        action = Some(PostmanImportAction::Import(plan));
                    }
                });
            },
        );

        if should_close {
            self.picker = None;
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
