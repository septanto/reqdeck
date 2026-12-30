//! Modal dialog for pasting a `curl` command, previewing the formatted `.http` block,
//! and importing it into either the active `.http` file or a new `.http` file.

use crate::theme;
use eframe::egui;
use reqdeck_core::{
    curl::{self, CurlImportResult, CurlParseOptions},
    parser::Request,
    workspace::Workspace,
};
use std::path::{Path, PathBuf};

/// Where an imported cURL request should be saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CurlImportTarget {
    AppendToActive,
    CreateFile(PathBuf),
}

/// Action returned by [`CurlImportDialog::show`].
pub enum CurlImportAction {
    Import {
        target: CurlImportTarget,
        request: Request,
        title: String,
    },
    Cancel,
}

/// State for the **Import cURL** modal dialog.
pub struct CurlImportDialog {
    pub input: String,
    pub pretty_json: bool,
    pub title: String,
    title_edited: bool,
    pub active_http_path: Option<PathBuf>,
    pub create_new_file: bool,
    pub new_file_path: String,
    new_file_path_edited: bool,
    parsed: Option<CurlImportResult>,
    parse_error: Option<String>,
    path_error: Option<String>,
    pub error: Option<String>,
    focus_input: bool,
}

impl CurlImportDialog {
    pub fn new(active_http_path: Option<PathBuf>) -> Self {
        let create_new_file = active_http_path.is_none();
        Self {
            input: String::new(),
            pretty_json: true,
            title: String::new(),
            title_edited: false,
            active_http_path,
            create_new_file,
            new_file_path: String::new(),
            new_file_path_edited: false,
            parsed: None,
            parse_error: None,
            path_error: None,
            error: None,
            focus_input: true,
        }
    }

    #[cfg(test)]
    pub fn path_error(&self) -> Option<&str> {
        self.path_error.as_deref()
    }

    pub fn can_import(&self) -> bool {
        self.parsed.is_some()
            && self.parse_error.is_none()
            && (!self.create_new_file || self.path_error.is_none())
    }

    fn reparse(&mut self, workspace: &Workspace) {
        self.error = None;
        if self.input.trim().is_empty() {
            self.parsed = None;
            self.parse_error = None;
            self.revalidate_path(workspace);
            return;
        }
        let options = CurlParseOptions {
            pretty_json: self.pretty_json,
        };
        match curl::parse_curl(&self.input, &options) {
            Ok(result) => {
                if !self.title_edited {
                    self.title = result.suggested_title.clone();
                }
                if !self.new_file_path_edited {
                    self.new_file_path = result.suggested_filename.clone();
                }
                self.parsed = Some(result);
                self.parse_error = None;
            }
            Err(err) => {
                self.parsed = None;
                self.parse_error = Some(format!("{err:#}"));
            }
        }
        self.revalidate_path(workspace);
    }

    pub(crate) fn revalidate_path(&mut self, workspace: &Workspace) {
        if !self.create_new_file {
            self.path_error = None;
            return;
        }
        let trimmed = self.new_file_path.trim();
        if trimmed.is_empty() {
            self.path_error = if self.parsed.is_some() {
                Some("Enter a file path ending with .http".into())
            } else {
                None
            };
            return;
        }
        self.path_error = workspace
            .validate_new_http_file_path(Path::new(trimmed))
            .err()
            .map(|err| format!("{err:#}"));
    }

    fn build_import_action(&self) -> Option<CurlImportAction> {
        let parsed = self.parsed.as_ref()?;
        let target = if self.create_new_file {
            CurlImportTarget::CreateFile(PathBuf::from(self.new_file_path.trim()))
        } else {
            CurlImportTarget::AppendToActive
        };
        Some(CurlImportAction::Import {
            target,
            request: parsed.request.clone(),
            title: self.title.trim().to_owned(),
        })
    }

    pub fn show(&mut self, ctx: &egui::Context, workspace: &Workspace) -> Option<CurlImportAction> {
        let ctrl_enter = self.can_import()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
        let mut action = None;

        let (_, should_close) = theme::show_modal(
            ctx,
            "curl_import",
            580.0,
            360.0,
            "Import cURL",
            false,
            |ui, p| {
                ui.label(
                    egui::RichText::new(
                        "Paste a single- or multi-line curl command to import as a plain-text .http request.",
                    )
                    .small()
                    .color(p.weak),
                );
                ui.add_space(6.0);

                // Input textarea
                let mut needs_reparse = false;
                let input_resp = egui::ScrollArea::vertical()
                    .id_salt("curl_import_input_scroll")
                    .max_height(140.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.input)
                                .id_salt("curl_import_input")
                                .font(egui::TextStyle::Monospace)
                                .code_editor()
                                .desired_rows(5)
                                .desired_width(f32::INFINITY)
                                .hint_text(
                                    "curl 'https://api.example.com/users' \\\n  -H 'Accept: application/json'",
                                ),
                        )
                    })
                    .inner;
                if self.focus_input {
                    input_resp.request_focus();
                    self.focus_input = false;
                }
                if input_resp.changed() {
                    needs_reparse = true;
                }

                ui.add_space(6.0);

                // Title + pretty-print toggle
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Title:").color(p.weak));
                    let title_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.title)
                            .id_salt("curl_import_title")
                            .hint_text("POST /v1/users")
                            .desired_width((ui.available_width() - 180.0).max(120.0)),
                    );
                    if title_resp.changed() {
                        self.title_edited = true;
                    }
                    if ui
                        .checkbox(&mut self.pretty_json, "Pretty-print JSON body")
                        .changed()
                    {
                        needs_reparse = true;
                    }
                });

                if needs_reparse {
                    self.reparse(workspace);
                }

                ui.add_space(6.0);

                // Destination selector
                let mut dest_changed = false;
                let has_active_http = self.active_http_path.is_some();
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Save to:").color(p.weak));
                    let append_label = match &self.active_http_path {
                        Some(path) => format!(
                            "Append to {}",
                            reqdeck_core::fs_safe::format_posix_path(path)
                        ),
                        None => "Append to active .http file".to_owned(),
                    };
                    if ui
                        .add_enabled(
                            has_active_http,
                            egui::RadioButton::new(!self.create_new_file, append_label),
                        )
                        .clicked()
                    {
                        self.create_new_file = false;
                        dest_changed = true;
                    }
                    if ui
                        .radio_value(&mut self.create_new_file, true, "Create new .http file")
                        .clicked()
                    {
                        dest_changed = true;
                    }
                });

                if self.create_new_file {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("File path:").color(p.weak));
                        let path_resp = ui.add(
                            egui::TextEdit::singleline(&mut self.new_file_path)
                                .id_salt("curl_import_new_path")
                                .hint_text("api/imported.http")
                                .desired_width(f32::INFINITY),
                        );
                        if path_resp.changed() {
                            self.new_file_path_edited = true;
                            dest_changed = true;
                        }
                    });
                }

                if dest_changed {
                    self.error = None;
                    self.revalidate_path(workspace);
                }

                if let Some(err) = &self.path_error {
                    ui.colored_label(p.danger, err);
                }
                if let Some(err) = &self.parse_error {
                    ui.add_space(4.0);
                    ui.colored_label(p.danger, err);
                }

                // Live preview
                if let Some(parsed) = &self.parsed {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.label(
                        egui::RichText::new("Preview")
                            .small()
                            .strong()
                            .color(p.weak),
                    );
                    let preview =
                        curl::format_imported_http_block(&parsed.request, &self.title, "\n");
                    egui::Frame::new()
                        .fill(p.panel)
                        .stroke(egui::Stroke::new(1.0, p.border))
                        .corner_radius(6.0)
                        .inner_margin(egui::Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            egui::ScrollArea::both()
                                .id_salt("curl_import_preview")
                                .max_height(130.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&preview)
                                                .monospace()
                                                .small()
                                                .color(p.text),
                                        )
                                        .wrap_mode(egui::TextWrapMode::Extend),
                                    );
                                });
                        });

                    if parsed.contains_credentials {
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(
                                "Note: Contains literal credentials — consider moving tokens or keys to env/*.env or {{$env.NAME}} before committing.",
                            )
                            .small()
                            .color(p.warning),
                        );
                    }

                    if !parsed.warnings.is_empty() {
                        ui.add_space(4.0);
                        egui::CollapsingHeader::new(format!(
                            "Warnings ({})",
                            parsed.warnings.len()
                        ))
                        .default_open(false)
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("curl_import_warnings")
                                .max_height(90.0)
                                .show(ui, |ui| {
                                    for warning in &parsed.warnings {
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

                if let Some(error) = &self.error {
                    ui.add_space(4.0);
                    ui.colored_label(p.danger, error);
                }

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        action = Some(CurlImportAction::Cancel);
                    }
                    let can_import = self.can_import();
                    if (ui
                        .add_enabled(can_import, theme::primary(p, "Import"))
                        .clicked()
                        || (ctrl_enter && can_import))
                        && let Some(import_action) = self.build_import_action()
                    {
                        action = Some(import_action);
                    }
                });
            },
        );

        if should_close {
            Some(CurlImportAction::Cancel)
        } else {
            action
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_live_validates_new_path_and_cancels_on_escape() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("existing.http"),
            "GET https://example.test\n",
        )
        .unwrap();
        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();

        let mut dialog = CurlImportDialog::new(Some(PathBuf::from("existing.http")));
        assert!(!dialog.create_new_file);
        assert!(!dialog.can_import());

        dialog.input = "curl -X POST https://api.test/users --data-raw '{\"a\":1}'".into();
        dialog.reparse(&ws);
        assert!(dialog.can_import());
        assert_eq!(dialog.title, "POST /users");
        assert_eq!(dialog.new_file_path, "users.http");

        // Switching to a colliding path blocks import.
        dialog.create_new_file = true;
        dialog.new_file_path = "existing.http".into();
        dialog.revalidate_path(&ws);
        assert!(dialog.path_error().is_some());
        assert!(!dialog.can_import());

        // Switching to a valid path enables import again.
        dialog.new_file_path = "sub/users.http".into();
        dialog.revalidate_path(&ws);
        assert!(dialog.path_error().is_none());
        assert!(dialog.can_import());
    }
}
