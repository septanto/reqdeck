use eframe::egui;
pub use posterman_core::file_dialog::{DialogAction, FileOperation};
use posterman_core::file_ops::{DirTicket, FileTicket};
use std::{
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
};

pub struct FileDialog {
    inner: posterman_core::file_dialog::FileDialog,
    focus: bool,
}

impl Deref for FileDialog {
    type Target = posterman_core::file_dialog::FileDialog;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for FileDialog {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl FileDialog {
    pub fn create(parent: &Path) -> Self {
        Self {
            inner: posterman_core::file_dialog::FileDialog::create(parent),
            focus: true,
        }
    }

    pub fn create_dir(parent: &Path) -> Self {
        Self {
            inner: posterman_core::file_dialog::FileDialog::create_dir(parent),
            focus: true,
        }
    }

    pub fn rename(ticket: FileTicket) -> Self {
        Self {
            inner: posterman_core::file_dialog::FileDialog::rename(ticket),
            focus: true,
        }
    }

    pub fn delete(ticket: FileTicket) -> Self {
        Self {
            inner: posterman_core::file_dialog::FileDialog::delete(ticket),
            focus: true,
        }
    }

    pub fn rename_dir(ticket: DirTicket) -> Self {
        Self {
            inner: posterman_core::file_dialog::FileDialog::rename_dir(ticket),
            focus: true,
        }
    }

    pub fn delete_dir(ticket: DirTicket) -> Self {
        Self {
            inner: posterman_core::file_dialog::FileDialog::delete_dir(ticket),
            focus: true,
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Option<DialogAction> {
        let escape =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        // Enter submits path dialogs, but is never a shortcut for permanent deletion.
        let enter =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let deleting = self.inner.is_delete();
        let (title, button) = match self.inner.operation {
            FileOperation::Create => ("Create file", "Create"),
            FileOperation::CreateDir => ("Create folder", "Create"),
            FileOperation::Rename(_) => ("Rename file", "Rename"),
            FileOperation::RenameDir(_) => ("Rename folder", "Rename"),
            FileOperation::Delete(_) => ("Delete file?", "Delete permanently"),
            FileOperation::DeleteDir(_) => ("Delete folder?", "Delete permanently"),
        };
        let mut action = None;
        let modal = egui::Modal::new(egui::Id::new("file_operation"))
            .frame(crate::theme::modal_frame(&crate::theme::Palette::of(ctx)))
            .show(ctx, |ui| {
                ui.set_width(480.0_f32.min((ctx.content_rect().width() - 40.0).max(200.0)));
                let p = crate::theme::Palette::of(ui.ctx());
                ui.label(
                    egui::RichText::new(title)
                        .size(15.0)
                        .strong()
                        .color(if deleting { p.danger } else { p.text }),
                );
                ui.add_space(4.0);
                if deleting {
                    ui.label(
                        egui::RichText::new(&self.inner.path)
                            .monospace()
                            .color(p.accent),
                    );
                    ui.label(
                        egui::RichText::new(
                            match &self.inner.operation {
                                FileOperation::DeleteDir(_) => "This permanently deletes this empty folder only. A folder that contains anything is left untouched. There is no trash or undo.",
                                _ => "This permanently deletes this one file, not a folder. There is no trash or undo.",
                            },
                        )
                        .color(p.text),
                    );
                    ui.label(
                        egui::RichText::new("Modified buffers were saved before this confirmation opened.")
                            .small()
                            .color(p.weak),
                    );
                } else {
                    ui.label(
                        egui::RichText::new("Workspace-relative path; parent folders must already exist.")
                            .color(p.weak),
                    );
                    match &self.inner.operation {
                        FileOperation::Rename(ticket) => {
                            ui.label(
                                egui::RichText::new(format!("From: {}", ticket.path.display()))
                                    .small()
                                    .color(p.weak),
                            );
                        }
                        FileOperation::RenameDir(ticket) => {
                            ui.label(
                                egui::RichText::new(format!("From: {}", ticket.path.display()))
                                    .small()
                                    .color(p.weak),
                            );
                        }
                        _ => {}
                    }
                    let mut output = egui::TextEdit::singleline(&mut self.inner.path).id_salt("file_path").desired_width(f32::INFINITY).show(ui);
                    if self.focus {
                        output.response.request_focus();
                        output.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0), egui::text::CCursor::new(self.inner.path.chars().count()))));
                        output.state.store(ctx, output.response.id);
                    }
                }
                if let Some(error) = &self.inner.error {
                    ui.colored_label(p.danger, error);
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let cancel = ui.button("Cancel");
                    if deleting && self.focus { cancel.request_focus(); }
                    if cancel.clicked() { action = Some(DialogAction::Cancel); }
                    let apply = if deleting {
                        ui.add(crate::theme::danger(&p, button))
                    } else {
                        ui.add(crate::theme::primary(&p, button))
                    };
                    if apply.clicked() || (enter && !deleting) {
                        action = Some(DialogAction::Apply(PathBuf::from(self.inner.path.as_str())));
                    }
                });
                self.focus = false;
            });
        if escape || modal.should_close() {
            Some(DialogAction::Cancel)
        } else {
            action
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn create_dialog_prefills_directory_and_enter_submits() {
        let ctx = egui::Context::default();
        let mut dialog = FileDialog::create(Path::new("auth"));
        ctx.run_ui(egui::RawInput::default(), |ui| {
            dialog.show(ui.ctx());
        })
        .textures_delta
        .clear();
        ctx.run_ui(key_input(egui::Key::Enter), |ui| {
            assert!(matches!(dialog.show(ui.ctx()), Some(DialogAction::Apply(path)) if path == Path::new("auth/new.http")));
        }).textures_delta.clear();
    }

    #[test]
    fn enter_never_confirms_deletion_and_escape_cancels() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.http"), "keep").unwrap();
        let ticket = posterman_core::file_ops::ticket(dir.path(), Path::new("a.http")).unwrap();
        let mut dialog = FileDialog::delete(ticket);
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            dialog.show(ui.ctx());
        })
        .textures_delta
        .clear();
        ctx.run_ui(key_input(egui::Key::Enter), |ui| {
            assert!(dialog.show(ui.ctx()).is_none());
        })
        .textures_delta
        .clear();
        ctx.run_ui(key_input(egui::Key::Escape), |ui| {
            assert!(matches!(dialog.show(ui.ctx()), Some(DialogAction::Cancel)));
        })
        .textures_delta
        .clear();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.http")).unwrap(),
            "keep"
        );
    }
}
