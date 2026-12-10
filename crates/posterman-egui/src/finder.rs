use eframe::egui;
pub use posterman_core::finder::MAX_RESULTS;
use std::{
    ops::{Deref, DerefMut},
    path::PathBuf,
};

#[derive(Debug, PartialEq, Eq)]
pub enum FinderAction {
    Open(PathBuf),
    Cancel,
}

pub struct FileFinder {
    inner: posterman_core::finder::FileFinder,
    focus_query: bool,
    pub error: Option<String>,
}

impl Deref for FileFinder {
    type Target = posterman_core::finder::FileFinder;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for FileFinder {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl FileFinder {
    pub fn new(paths: Vec<PathBuf>) -> Self {
        Self {
            inner: posterman_core::finder::FileFinder::new(paths),
            focus_query: true,
            error: None,
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Option<FinderAction> {
        let initial = self.focus_query;
        let escape =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let enter =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let up =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp));
        let down =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown));
        let mut action = None;
        let mut cancel_focused = false;
        let (_, should_close) = crate::theme::show_modal(
            ctx,
            "file_finder",
            520.0,
            200.0,
            "Find file",
            false,
            |ui, p| {
                let mut query = self.inner.query().to_owned();
                let response = ui.add(
                    egui::TextEdit::singleline(&mut query)
                        .id_salt("query")
                        .hint_text("Fuzzy search workspace-relative paths…")
                        .desired_width(f32::INFINITY),
                );
                if self.focus_query {
                    response.request_focus();
                    self.focus_query = false;
                }
                let changed = response.changed();
                if changed {
                    self.error = None;
                }
                self.inner.set_query(query);
                if up {
                    self.inner.move_selection(-1);
                }
                if down {
                    self.inner.move_selection(1);
                }
                if let Some(error) = &self.error {
                    ui.colored_label(p.danger, error);
                }
                ui.label(
                    egui::RichText::new(format!(
                        "Up / Down select · Enter opens · Esc cancels · {} toggles",
                        crate::theme::shortcut_label("P")
                    ))
                    .small()
                    .color(p.weak),
                );
                ui.add_space(4.0);
                let match_count = self.inner.matched_paths().len();
                if match_count == 0 {
                    ui.label(
                        egui::RichText::new(if self.inner.paths().is_empty() {
                            "No visible files in this workspace."
                        } else {
                            "No matching files."
                        })
                        .color(p.weak),
                    );
                } else {
                    let mut scroll = egui::ScrollArea::vertical()
                        .id_salt("finder_results")
                        .max_height(280.0);
                    if initial || changed {
                        scroll = scroll.vertical_scroll_offset(0.0);
                    }
                    let selected = self.inner.selected_index();
                    scroll.show(ui, |ui| {
                        for (row, path) in self.inner.matched_paths().enumerate() {
                            let response = ui.selectable_label(
                                row == selected,
                                egui::RichText::new(path.display().to_string()).monospace(),
                            );
                            if row == selected && (up || down || changed) {
                                response.scroll_to_me(Some(egui::Align::Center));
                            }
                            if response.clicked() {
                                action = Some(FinderAction::Open(path.to_path_buf()));
                            }
                        }
                    });
                    ui.label(
                        egui::RichText::new(format!(
                            "{match_count} result(s) shown · at most {MAX_RESULTS}",
                        ))
                        .small()
                        .color(p.weak),
                    );
                }
                ui.add_space(6.0);
                let cancel = ui.button("Cancel");
                cancel_focused = cancel.has_focus();
                if cancel.clicked() {
                    action = Some(FinderAction::Cancel);
                }
            },
        );
        if escape || should_close {
            return Some(FinderAction::Cancel);
        }
        if enter {
            if cancel_focused {
                action = Some(FinderAction::Cancel);
            } else if let Some(path) = self.inner.selected_path() {
                action = Some(FinderAction::Open(path.to_path_buf()));
            }
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modal_keyboard_enter_and_escape_are_tested_without_native_window() {
        let ctx = egui::Context::default();
        let mut finder = FileFinder::new(
            ["users.http", "auth/login.http", "env/dev.env", "users.http"]
                .map(PathBuf::from)
                .to_vec(),
        );
        ctx.run_ui(egui::RawInput::default(), |ui| {
            finder.show(ui.ctx());
        })
        .textures_delta
        .clear();
        for (key, expected) in [
            (
                egui::Key::Enter,
                FinderAction::Open(PathBuf::from("auth/login.http")),
            ),
            (egui::Key::Escape, FinderAction::Cancel),
        ] {
            let input = egui::RawInput {
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            };
            ctx.run_ui(input, |ui| {
                assert_eq!(finder.show(ui.ctx()).as_ref(), Some(&expected));
            })
            .textures_delta
            .clear();
        }
    }

    #[test]
    fn enter_on_focused_cancel_button_cancels_finder() {
        let ctx = egui::Context::default();
        let mut finder = FileFinder::new(vec![PathBuf::from("users.http")]);
        ctx.run_ui(egui::RawInput::default(), |ui| {
            finder.show(ui.ctx());
        })
        .textures_delta
        .clear();
        // Tab from query input -> selectable result -> Cancel button.
        for _ in 0..2 {
            let tab = egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Tab,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            };
            ctx.run_ui(tab, |ui| {
                finder.show(ui.ctx());
            })
            .textures_delta
            .clear();
        }
        let enter = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        ctx.run_ui(enter, |ui| {
            assert_eq!(finder.show(ui.ctx()), Some(FinderAction::Cancel));
        })
        .textures_delta
        .clear();
    }
}
