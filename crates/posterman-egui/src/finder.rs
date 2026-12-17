use eframe::egui;
use posterman_core::finder::{FinderItem, WorkspaceFinder};
use std::{
    ops::{Deref, DerefMut},
    path::PathBuf,
};

#[derive(Debug, PartialEq, Eq)]
pub enum FinderAction {
    OpenFile(PathBuf),
    OpenRequest {
        path: PathBuf,
        block_index: usize,
        request_id: Option<String>,
        name: String,
    },
    Cancel,
}

impl FinderAction {
    pub(crate) fn from_item(item: &FinderItem) -> Self {
        match item {
            FinderItem::File(file) => Self::OpenFile(file.path.clone()),
            FinderItem::Request(req) => Self::OpenRequest {
                path: req.path.clone(),
                block_index: req.block_index,
                request_id: req.request_id.clone(),
                name: req.name.clone(),
            },
        }
    }
}

pub struct QuickFinder {
    inner: WorkspaceFinder,
    focus_query: bool,
    pub error: Option<String>,
}

impl Deref for QuickFinder {
    type Target = WorkspaceFinder;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for QuickFinder {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl QuickFinder {
    pub fn new(inner: WorkspaceFinder) -> Self {
        Self {
            inner,
            focus_query: true,
            error: None,
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Option<FinderAction> {
        let initial = self.focus_query;
        let enter =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let up =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp));
        let down =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown));
        let mut action = None;
        let (_, should_close) = crate::theme::show_modal(
            ctx,
            "file_finder",
            560.0,
            240.0,
            "Find files & requests",
            false,
            |ui, p| {
                let mut query = self.inner.query().to_owned();
                let response = ui.add(
                    egui::TextEdit::singleline(&mut query)
                        .id_salt("query")
                        .hint_text("Search files and requests…")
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
                let match_count = self.inner.matched_items().len();
                if match_count == 0 {
                    ui.label(egui::RichText::new("No matching files or requests.").color(p.weak));
                } else {
                    let mut scroll = egui::ScrollArea::vertical()
                        .id_salt("finder_results")
                        .max_height(300.0);
                    if initial || changed {
                        scroll = scroll.vertical_scroll_offset(0.0);
                    }
                    let selected = self.inner.selected_index();
                    scroll.show(ui, |ui| {
                        for (row, entry) in self.inner.matched_items().enumerate() {
                            let label = match entry.item {
                                FinderItem::File(file) => file.posix_path.clone(),
                                FinderItem::Request(req) => format!(
                                    "{} {} · {}",
                                    req.method.as_deref().unwrap_or("ERR"),
                                    req.name,
                                    req.posix_path
                                ),
                            };
                            let response = ui.selectable_label(
                                row == selected,
                                egui::RichText::new(label).monospace(),
                            );
                            if row == selected && (up || down || changed) {
                                response.scroll_to_me(Some(egui::Align::Center));
                            }
                            if response.clicked() {
                                action = Some(FinderAction::from_item(entry.item));
                            }
                        }
                    });
                }
            },
        );
        if should_close {
            return Some(FinderAction::Cancel);
        }
        if enter && let Some(item) = self.inner.selected_item() {
            action = Some(FinderAction::from_item(item));
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use posterman_core::finder::RequestIndexSnapshot;

    #[test]
    fn modal_keyboard_enter_and_escape_are_tested_without_native_window() {
        let ctx = egui::Context::default();
        let inner = WorkspaceFinder::from_snapshot(
            &["users.http", "auth/login.http", "env/dev.env", "users.http"].map(PathBuf::from),
            RequestIndexSnapshot::default(),
            None,
            None,
        );
        let mut finder = QuickFinder::new(inner);
        ctx.run_ui(egui::RawInput::default(), |ui| {
            finder.show(ui.ctx());
        })
        .textures_delta
        .clear();
        for (key, expected) in [
            (
                egui::Key::Enter,
                FinderAction::OpenFile(PathBuf::from("auth/login.http")),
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
}
