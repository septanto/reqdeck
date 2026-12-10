use eframe::egui;
use posterman_core::file_ops::{DirTicket, FileTicket};
use std::path::{Path, PathBuf};

pub enum FileOperation {
    Create,
    CreateDir,
    Rename(FileTicket),
    RenameDir(DirTicket),
    Delete(FileTicket),
    DeleteDir(DirTicket),
}

pub enum DialogAction {
    Apply(PathBuf),
    Cancel,
}

pub struct FileDialog {
    pub operation: FileOperation,
    pub path: String,
    pub error: Option<String>,
    pub sidecar_notice: Option<String>,
    focus: bool,
}

impl FileDialog {
    pub fn create(parent: &Path) -> Self {
        Self {
            operation: FileOperation::Create,
            path: parent.join("new.http").display().to_string(),
            error: None,
            sidecar_notice: None,
            focus: true,
        }
    }

    pub fn create_dir(parent: &Path) -> Self {
        Self {
            operation: FileOperation::CreateDir,
            path: parent.join("new-folder").display().to_string(),
            error: None,
            sidecar_notice: None,
            focus: true,
        }
    }

    pub fn rename(ticket: FileTicket) -> Self {
        Self {
            path: ticket.path.display().to_string(),
            operation: FileOperation::Rename(ticket),
            error: None,
            sidecar_notice: None,
            focus: true,
        }
    }

    pub fn delete(ticket: FileTicket) -> Self {
        Self {
            path: ticket.path.display().to_string(),
            operation: FileOperation::Delete(ticket),
            error: None,
            sidecar_notice: None,
            focus: true,
        }
    }

    pub fn rename_dir(ticket: DirTicket) -> Self {
        Self {
            path: ticket.path.display().to_string(),
            operation: FileOperation::RenameDir(ticket),
            error: None,
            sidecar_notice: None,
            focus: true,
        }
    }

    pub fn delete_dir(ticket: DirTicket) -> Self {
        Self {
            path: ticket.path.display().to_string(),
            operation: FileOperation::DeleteDir(ticket),
            error: None,
            sidecar_notice: None,
            focus: true,
        }
    }

    pub fn with_sidecar_notice(mut self, notice: Option<String>) -> Self {
        self.sidecar_notice = notice;
        self
    }

    pub fn is_delete(&self) -> bool {
        matches!(
            self.operation,
            FileOperation::Delete(_) | FileOperation::DeleteDir(_)
        )
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Option<DialogAction> {
        let escape =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        // Enter submits path dialogs, but is never a shortcut for permanent deletion.
        let enter =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let deleting = self.is_delete();
        let (title, button) = match self.operation {
            FileOperation::Create => ("Create file", "Create"),
            FileOperation::CreateDir => ("Create folder", "Create"),
            FileOperation::Rename(_) => ("Rename file", "Rename"),
            FileOperation::RenameDir(_) => ("Rename folder", "Rename"),
            FileOperation::Delete(_) => ("Delete file?", "Delete permanently"),
            FileOperation::DeleteDir(_) => ("Delete folder?", "Delete permanently"),
        };
        let mut action = None;
        let (_, should_close) = crate::theme::show_modal(
            ctx,
            "file_operation",
            480.0,
            200.0,
            title,
            deleting,
            |ui, p| {
                if deleting {
                    ui.label(egui::RichText::new(&self.path).monospace().color(p.accent));
                    ui.label(
                        egui::RichText::new(
                            match &self.operation {
                                FileOperation::DeleteDir(_) => "This permanently deletes this empty folder only. A folder that contains anything is left untouched. There is no trash or undo.",
                                _ => "This permanently deletes this one file, not a folder. There is no trash or undo.",
                            },
                        )
                        .color(p.text),
                    );
                    ui.label(
                        egui::RichText::new(
                            "Modified buffers were saved before this confirmation opened.",
                        )
                        .small()
                        .color(p.weak),
                    );
                } else {
                    ui.label(
                        egui::RichText::new(
                            "Workspace-relative path; parent folders must already exist.",
                        )
                        .color(p.weak),
                    );
                    match &self.operation {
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
                    let mut output = egui::TextEdit::singleline(&mut self.path)
                        .id_salt("file_path")
                        .desired_width(f32::INFINITY)
                        .show(ui);
                    if self.focus {
                        output.response.request_focus();
                        output
                            .state
                            .cursor
                            .set_char_range(Some(egui::text::CCursorRange::two(
                                egui::text::CCursor::new(0),
                                egui::text::CCursor::new(self.path.chars().count()),
                            )));
                        output.state.store(ctx, output.response.id);
                    }
                }
                if let Some(notice) = &self.sidecar_notice {
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(notice).small().color(p.warning));
                }
                if let Some(error) = &self.error {
                    ui.colored_label(p.danger, error);
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let cancel = ui.button("Cancel");
                    if deleting && self.focus {
                        cancel.request_focus();
                    }
                    if cancel.clicked() || (enter && !deleting && cancel.has_focus()) {
                        action = Some(DialogAction::Cancel);
                    }
                    let apply = if deleting {
                        ui.add(crate::theme::danger(p, button))
                    } else {
                        ui.add(crate::theme::primary(p, button))
                    };
                    if apply.clicked() || (enter && !deleting && !cancel.has_focus()) {
                        action = Some(DialogAction::Apply(PathBuf::from(self.path.as_str())));
                    }
                });
                self.focus = false;
            },
        );
        if escape || should_close {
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
