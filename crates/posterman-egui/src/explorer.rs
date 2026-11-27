use eframe::egui;
use posterman_core::explorer::{Action, Entry};
use std::path::Path;

pub fn show(ui: &mut egui::Ui, entries: &[Entry], selected: Option<&Path>) -> Option<Action> {
    let mut clicked = None;
    for entry in entries {
        let name = entry.path.file_name().unwrap_or_default().to_string_lossy();
        if entry.is_directory {
            let response = egui::CollapsingHeader::new(name.as_ref())
                .id_salt(&entry.path)
                .default_open(true)
                .show(ui, |ui| {
                    if let Some(path) = show(ui, &entry.children, selected) {
                        clicked = Some(path);
                    }
                });
            response.header_response.context_menu(|ui| {
                if ui.button("New file here…").clicked() {
                    clicked = Some(Action::Create(entry.path.clone()));
                    ui.close();
                }
                if ui.button("New folder here…").clicked() {
                    clicked = Some(Action::CreateDir(entry.path.clone()));
                    ui.close();
                }
                if ui.button("Rename…").clicked() {
                    clicked = Some(Action::RenameDir(entry.path.clone()));
                    ui.close();
                }
                if ui.button("Delete…").clicked() {
                    clicked = Some(Action::DeleteDir(entry.path.clone()));
                    ui.close();
                }
            });
        } else {
            let response = ui
                .selectable_label(selected == Some(entry.path.as_path()), name.as_ref())
                .on_hover_text(entry.path.display().to_string());
            if response.clicked() {
                clicked = Some(Action::Open(entry.path.clone()));
            }
            response.context_menu(|ui| {
                if ui.button("Open").clicked() {
                    clicked = Some(Action::Open(entry.path.clone()));
                    ui.close();
                }
                if ui.button("New file here…").clicked() {
                    clicked = Some(Action::Create(
                        entry.path.parent().unwrap_or(Path::new("")).to_path_buf(),
                    ));
                    ui.close();
                }
                if ui.button("Rename…").clicked() {
                    clicked = Some(Action::Rename(entry.path.clone()));
                    ui.close();
                }
                if ui.button("Delete…").clicked() {
                    clicked = Some(Action::Delete(entry.path.clone()));
                    ui.close();
                }
            });
        }
    }
    clicked
}
