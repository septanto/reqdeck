//! Shared native file-picker guard, debounced collision validator, and UI building blocks
//! used across the OpenAPI, Postman, and cURL import dialogs (and the workspace folder picker).

use crate::theme::{self, Palette};
use eframe::egui;
use reqdeck_core::fs_safe;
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

/// Process-wide guard ensuring at most one native `rfd` modal is open at a time.
static NATIVE_PICKER_OPEN: AtomicBool = AtomicBool::new(false);

struct PickerGuard;
impl Drop for PickerGuard {
    fn drop(&mut self) {
        NATIVE_PICKER_OPEN.store(false, Ordering::Release);
    }
}

/// Result of polling an in-flight [`NativeFilePicker`].
pub(crate) enum PollPicker<T> {
    Idle,
    Picked(T, Option<PathBuf>),
    Disconnected,
}

/// Non-blocking wrapper around `rfd::FileDialog` on a background thread with a shared
/// process-global concurrency guard.
pub(crate) struct NativeFilePicker<T> {
    active: Option<(T, mpsc::Receiver<Option<PathBuf>>)>,
}

impl<T> Default for NativeFilePicker<T> {
    fn default() -> Self {
        Self { active: None }
    }
}

impl<T> NativeFilePicker<T> {
    pub(crate) fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.active.is_some() || NATIVE_PICKER_OPEN.load(Ordering::Acquire)
    }

    pub(crate) fn cancel(&mut self) {
        self.active = None;
    }

    pub(crate) fn start(
        &mut self,
        ctx: &egui::Context,
        tag: T,
        thread_name: &str,
        pick: impl FnOnce() -> Option<PathBuf> + Send + 'static,
    ) -> Result<(), String> {
        if self.active.is_some()
            || NATIVE_PICKER_OPEN
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return Ok(());
        }
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        self.active = Some((tag, receiver));
        let spawn = std::thread::Builder::new()
            .name(thread_name.into())
            .spawn(move || {
                let _guard = PickerGuard;
                let _ = sender.send(pick());
                ctx.request_repaint();
            });
        if let Err(err) = spawn {
            NATIVE_PICKER_OPEN.store(false, Ordering::Release);
            self.active = None;
            return Err(err.to_string());
        }
        Ok(())
    }

    pub(crate) fn poll(&mut self) -> PollPicker<T> {
        let Some((_, receiver)) = &self.active else {
            return PollPicker::Idle;
        };
        match receiver.try_recv() {
            Ok(picked) => {
                let (tag, _) = self.active.take().expect("active picker checked above");
                PollPicker::Picked(tag, picked)
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.active = None;
                PollPicker::Disconnected
            }
            Err(mpsc::TryRecvError::Empty) => PollPicker::Idle,
        }
    }
}

/// Debounced workspace path-collision and plan-validation state shared by multi-file import dialogs.
#[derive(Default)]
pub(crate) struct DebouncedCollisionState {
    pub path_errors: HashMap<PathBuf, String>,
    pub general_errors: Vec<String>,
    pub plan_error: Option<String>,
    pending_validate_at: Option<f64>,
}

impl DebouncedCollisionState {
    pub(crate) fn clear_collisions(&mut self) {
        self.path_errors.clear();
        self.general_errors.clear();
    }

    pub(crate) fn clear_all(&mut self) {
        self.clear_collisions();
        self.plan_error = None;
        self.pending_validate_at = None;
    }

    #[cfg(test)]
    pub(crate) fn has_collisions(&self) -> bool {
        !self.path_errors.is_empty() || !self.general_errors.is_empty()
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.pending_validate_at.is_none()
            && self.path_errors.is_empty()
            && self.general_errors.is_empty()
            && self.plan_error.is_none()
    }

    pub(crate) fn cancel_pending(&mut self) {
        self.pending_validate_at = None;
    }

    pub(crate) fn schedule(&mut self, ctx: &egui::Context, now: f64) {
        self.pending_validate_at = Some(now + VALIDATE_DEBOUNCE_SECS);
        ctx.request_repaint_after(Duration::from_secs_f64(VALIDATE_DEBOUNCE_SECS));
    }

    pub(crate) fn set_plan_error(&mut self, error: String) {
        self.clear_collisions();
        self.pending_validate_at = None;
        self.plan_error = Some(error);
    }

    pub(crate) fn clear_plan_error(&mut self) {
        self.plan_error = None;
    }

    pub(crate) fn apply_validation<I>(&mut self, errors: I)
    where
        I: IntoIterator<Item = (PathBuf, String)>,
    {
        self.clear_collisions();
        for (path, message) in errors {
            if path.as_os_str().is_empty() {
                self.general_errors.push(message);
            } else {
                self.path_errors.insert(path, message);
            }
        }
    }

    /// Return `true` when the debounce timer has elapsed and the caller should revalidate.
    pub(crate) fn poll_due(&mut self, ctx: &egui::Context, now: f64) -> bool {
        let Some(validate_at) = self.pending_validate_at else {
            return false;
        };
        if now >= validate_at {
            self.pending_validate_at = None;
            true
        } else {
            ctx.request_repaint_after(Duration::from_secs_f64((validate_at - now).max(0.02)));
            false
        }
    }

    pub(crate) fn show_errors(&self, ui: &mut egui::Ui, error: Option<&str>, p: &Palette) {
        for err in &self.general_errors {
            ui.colored_label(p.danger, err);
        }
        if let Some(error) = error {
            ui.add_space(4.0);
            ui.colored_label(p.danger, error);
        }
        if let Some(error) = &self.plan_error {
            ui.add_space(4.0);
            ui.colored_label(p.danger, error);
        }
    }
}

pub(crate) struct SourceFileRowConfig<'a> {
    pub label: &'a str,
    pub id_salt: &'a str,
    pub hint: &'a str,
    pub load_label: &'a str,
    pub load_primary: bool,
    pub input_width: f32,
    pub loading: bool,
    pub picker_busy: bool,
    pub show_clear: bool,
}

#[derive(Default)]
pub(crate) struct SourceFileRowOutcome {
    pub load: bool,
    pub browse: bool,
    pub clear: bool,
}

pub(crate) fn show_source_file_row(
    ui: &mut egui::Ui,
    path: &mut String,
    focus: Option<&mut bool>,
    config: SourceFileRowConfig<'_>,
    p: &Palette,
) -> SourceFileRowOutcome {
    let mut out = SourceFileRowOutcome::default();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(config.label).color(p.weak));
        let response = ui.add_enabled(
            !config.loading,
            egui::TextEdit::singleline(path)
                .id_salt(config.id_salt)
                .hint_text(config.hint)
                .desired_width(config.input_width),
        );
        if let Some(focus) = focus
            && *focus
        {
            response.request_focus();
            *focus = false;
        }
        if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            out.load = true;
        }
        if ui
            .add_enabled(
                !config.loading && !config.picker_busy,
                egui::Button::new("Browse…").small(),
            )
            .clicked()
        {
            out.browse = true;
        }
        let load_btn = if config.load_primary {
            theme::primary(p, config.load_label)
        } else {
            egui::Button::new(config.load_label).small()
        };
        if ui.add_enabled(!config.loading, load_btn).clicked() {
            out.load = true;
        }
        if config.show_clear
            && ui
                .add_enabled(!config.loading, egui::Button::new("Clear").small())
                .clicked()
        {
            out.clear = true;
        }
    });
    out
}

/// Shared destination folder + optional environment file inputs for multi-file import dialogs.
/// Returns `(text_changed, toggle_changed)`.
pub(crate) fn show_destination_fields(
    ui: &mut egui::Ui,
    target_folder: &mut String,
    generate_env: &mut bool,
    env_path: &mut String,
    target_id_salt: &str,
    env_id_salt: &str,
    p: &Palette,
) -> (bool, bool) {
    let mut text_changed = false;
    let mut toggle_changed = false;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Target folder:").color(p.weak));
        let resp = ui.add(
            egui::TextEdit::singleline(target_folder)
                .id_salt(target_id_salt)
                .desired_width(f32::INFINITY),
        );
        text_changed |= resp.changed();
    });
    ui.horizontal(|ui| {
        toggle_changed |= ui
            .checkbox(generate_env, "Generate environment file:")
            .changed();
        let resp = ui.add_enabled(
            *generate_env,
            egui::TextEdit::singleline(env_path)
                .id_salt(env_id_salt)
                .desired_width(f32::INFINITY),
        );
        text_changed |= resp.changed();
    });
    (text_changed, toggle_changed)
}

pub(crate) fn show_plan_preview_list<'a>(
    ui: &mut egui::Ui,
    scroll_id: &str,
    items: impl IntoIterator<Item = (&'a Path, String)>,
    path_errors: &HashMap<PathBuf, String>,
    p: &Palette,
) {
    egui::ScrollArea::vertical()
        .id_salt(scroll_id)
        .max_height(200.0)
        .show(ui, |ui| {
            for (path, suffix) in items {
                let err = path_errors.get(path);
                let display = fs_safe::format_posix_path(path);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format!("{display}  {suffix}"))
                            .monospace()
                            .color(if err.is_some() { p.danger } else { p.text }),
                    );
                });
                if let Some(err) = err {
                    ui.colored_label(p.danger, format!("  \u{21b3} {err}"));
                }
            }
        });
}

pub(crate) fn show_warnings_section(
    ui: &mut egui::Ui,
    scroll_id: &str,
    warnings: &[String],
    max_height: f32,
    p: &Palette,
) {
    if warnings.is_empty() {
        return;
    }
    ui.add_space(6.0);
    egui::CollapsingHeader::new(format!("Warnings ({})", warnings.len()))
        .default_open(false)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(scroll_id)
                .max_height(max_height)
                .show(ui, |ui| {
                    for warning in warnings {
                        ui.label(
                            egui::RichText::new(format!("\u{2022} {warning}"))
                                .small()
                                .color(p.warning),
                        );
                    }
                });
        });
}

/// Shared Cancel / Import button footer. Returns `(cancel_clicked, import_clicked)`.
pub(crate) fn show_import_footer(
    ui: &mut egui::Ui,
    can_import: bool,
    shortcut_import: bool,
    p: &Palette,
) -> (bool, bool) {
    let mut cancel = false;
    let mut import = false;
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if ui.button("Cancel").clicked() {
            cancel = true;
        }
        if ui
            .add_enabled(can_import, theme::primary(p, "Import"))
            .clicked()
            || (shortcut_import && can_import)
        {
            import = true;
        }
    });
    (cancel, import)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debounced_collision_state_keeps_plan_error_distinct_from_path_collisions() {
        let mut state = DebouncedCollisionState::default();
        assert!(state.is_ready());
        assert!(!state.has_collisions());

        state.apply_validation(vec![
            (PathBuf::from("api/users.http"), "already exists".into()),
            (PathBuf::new(), "workspace missing".into()),
        ]);
        assert!(state.has_collisions());
        assert!(!state.is_ready());
        assert_eq!(state.path_errors.len(), 1);
        assert_eq!(state.general_errors.len(), 1);

        // Setting a plan error clears stale collisions and blocks readiness.
        state.set_plan_error("invalid target folder".into());
        assert!(!state.has_collisions());
        assert!(!state.is_ready());
        assert_eq!(state.plan_error.as_deref(), Some("invalid target folder"));

        state.clear_plan_error();
        assert!(state.is_ready());
    }
}
