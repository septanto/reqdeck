use crate::{
    icons,
    theme::{self, Palette},
};
use eframe::egui;
use posterman_core::{
    auth::{AuthConfig, GitignoreStatus, SecretSlot, env_local_gitignore_status},
    env,
};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub enum AuthSecretHttpUpdate {
    /// Replace `slot` on `block_index` in `file_path` with `{{var_name}}`.
    ReplaceCardSecret {
        file_path: PathBuf,
        block_index: usize,
        auth_config: AuthConfig,
        slot: SecretSlot,
    },
}

pub struct AuthSecretModal {
    pub var_name: String,
    pub secret_value: String,
    pub reveal_value: bool,
    pub gitignore: GitignoreStatus,
    pub preview_auth: Option<(AuthConfig, SecretSlot)>,
    pub http_update: Option<AuthSecretHttpUpdate>,
    pub error: Option<String>,
    focus_target: FocusTarget,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FocusTarget {
    VarName,
    SecretValue,
    None,
}

pub enum AuthSecretAction {
    Save {
        var_name: String,
        secret_value: String,
        http_update: Option<AuthSecretHttpUpdate>,
    },
    Cancel,
}

impl AuthSecretModal {
    pub fn new_blank(root: &Path) -> Self {
        Self {
            var_name: String::new(),
            secret_value: String::new(),
            reveal_value: false,
            gitignore: env_local_gitignore_status(root),
            preview_auth: None,
            http_update: None,
            error: None,
            focus_target: FocusTarget::VarName,
        }
    }

    pub fn for_variable(
        root: &Path,
        var_name: impl Into<String>,
        secret_value: impl Into<String>,
    ) -> Self {
        let var_name = var_name.into();
        let secret_value = secret_value.into();
        let focus_target = if var_name.trim().is_empty() {
            FocusTarget::VarName
        } else {
            FocusTarget::SecretValue
        };
        Self {
            var_name,
            secret_value,
            reveal_value: false,
            gitignore: env_local_gitignore_status(root),
            preview_auth: None,
            http_update: None,
            error: None,
            focus_target,
        }
    }

    pub fn with_http_update(
        mut self,
        auth_config: AuthConfig,
        slot: SecretSlot,
        http_update: Option<AuthSecretHttpUpdate>,
    ) -> Self {
        self.preview_auth = Some((auth_config, slot));
        self.http_update = http_update;
        self
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Option<AuthSecretAction> {
        let mut submit = false;
        let mut cancel =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));

        let trimmed_name_before = self.var_name.trim().to_owned();
        let name_err = if self.var_name.is_empty() {
            None
        } else if !env::is_valid_name(&trimmed_name_before) {
            Some("Use letters, digits, '_', '.', or '-' (starting with a letter or '_').")
        } else {
            None
        };
        let value_err = if self.secret_value.contains(['\0', '\r', '\n']) {
            Some("Secret value cannot contain newline or NUL characters.")
        } else {
            None
        };
        let can_save = !trimmed_name_before.is_empty() && name_err.is_none() && value_err.is_none();

        let (_, should_close) = theme::show_modal(
            ctx,
            "auth_secret_env_local_modal",
            480.0,
            260.0,
            "Store Secret in .env.local",
            false,
            |ui, p| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(
                        icons::rich(ui.ctx(), icons::KEY_ROUND)
                            .size(14.0)
                            .color(p.accent),
                    );
                    ui.label(
                        egui::RichText::new(
                            "Credentials are saved locally in workspace .env.local and referenced via {{variable}} in .http files.",
                        )
                        .small()
                        .color(p.weak),
                    );
                });
                ui.add_space(10.0);

                // 1. Variable Name
                ui.label(
                    egui::RichText::new("Variable Name")
                        .small()
                        .strong()
                        .color(p.text),
                );
                ui.add_space(3.0);
                let name_id = ui.make_persistent_id("auth_secret_var_name");
                let name_focused = ui.ctx().memory(|m| m.has_focus(name_id));
                let name_resp =
                    theme::inline_input_frame_state(p, name_focused, name_err.is_some())
                        .show(ui, |ui| {
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut self.var_name)
                                    .id(name_id)
                                    .font(egui::TextStyle::Monospace)
                                    .frame(egui::Frame::NONE)
                                    .hint_text("accessToken")
                                    .desired_width(f32::INFINITY),
                            );
                            resp.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::Role::TextInput,
                                    ui.is_enabled(),
                                    "Variable Name",
                                )
                            });
                            resp
                        })
                        .inner;
                if self.focus_target == FocusTarget::VarName {
                    name_resp.request_focus();
                    self.focus_target = FocusTarget::None;
                }
                if name_resp.changed() {
                    self.error = None;
                }
                if let Some(err) = name_err {
                    ui.add_space(2.0);
                    ui.label(egui::RichText::new(err).small().color(p.danger));
                }

                ui.add_space(8.0);

                // 2. Secret Value (masked by default with eye toggle)
                ui.label(
                    egui::RichText::new("Secret Value")
                        .small()
                        .strong()
                        .color(p.text),
                );
                ui.add_space(3.0);
                let val_id = ui.make_persistent_id("auth_secret_value");
                let val_focused = ui.ctx().memory(|m| m.has_focus(val_id));
                let val_resp = theme::inline_input_frame_state(p, val_focused, value_err.is_some())
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let edit_w = (ui.available_width() - 28.0).max(120.0);
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut self.secret_value)
                                    .id(val_id)
                                    .password(!self.reveal_value)
                                    .font(egui::TextStyle::Monospace)
                                    .frame(egui::Frame::NONE)
                                    .hint_text("Paste token, password, or API key…")
                                    .desired_width(edit_w),
                            );
                            resp.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::Role::TextInput,
                                    ui.is_enabled(),
                                    "Secret Value",
                                )
                            });
                            let (eye_icon, eye_tip) = if self.reveal_value {
                                (icons::EYE_OFF, "Hide secret value")
                            } else {
                                (icons::EYE, "Reveal secret value")
                            };
                            if theme::icon_button(
                                ui,
                                eye_icon,
                                "Toggle secret visibility",
                                self.reveal_value,
                                true,
                                p,
                            )
                            .on_hover_text(eye_tip)
                            .clicked()
                            {
                                self.reveal_value = !self.reveal_value;
                            }
                            resp
                        })
                        .inner
                    })
                    .inner;
                if self.focus_target == FocusTarget::SecretValue {
                    val_resp.request_focus();
                    self.focus_target = FocusTarget::None;
                }
                if val_resp.changed() {
                    self.error = None;
                }
                if let Some(err) = value_err {
                    ui.add_space(2.0);
                    ui.label(egui::RichText::new(err).small().color(p.danger));
                }

                // Enter submits when valid
                if can_save
                    && (name_resp.lost_focus() || val_resp.lost_focus())
                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                {
                    submit = true;
                }

                ui.add_space(8.0);

                // 3. Preview in .http
                ui.label(
                    egui::RichText::new("Preview in .http")
                        .small()
                        .strong()
                        .color(p.text),
                );
                ui.add_space(3.0);
                let display_var = {
                    let cur = self.var_name.trim();
                    if cur.is_empty() {
                        "secretVar".to_owned()
                    } else {
                        cur.to_owned()
                    }
                };
                let preview_text = match &self.preview_auth {
                    Some((cfg, slot)) => cfg.with_placeholder(*slot, &display_var).http_preview(),
                    None => format!("{{{{{display_var}}}}}"),
                };
                egui::Frame::new()
                    .fill(p.text_edit)
                    .corner_radius(6)
                    .stroke(egui::Stroke::new(1.0, p.border))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        render_highlighted_preview(ui, &preview_text, p);
                    });

                ui.add_space(8.0);

                // 4. Security & .gitignore status banner
                show_gitignore_banner(ui, self.gitignore, p);

                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(format!(
                        "Also available via process env: export {display_var}=..."
                    ))
                    .small()
                    .color(p.weak),
                );

                if let Some(err) = &self.error {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(err).small().color(p.danger));
                }

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(can_save, theme::primary(p, "Save to .env.local"))
                            .clicked()
                        {
                            submit = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                });
            },
        );

        if should_close || cancel {
            return Some(AuthSecretAction::Cancel);
        }
        if submit {
            let final_name = self.var_name.trim().to_owned();
            if !final_name.is_empty()
                && env::is_valid_name(&final_name)
                && !self.secret_value.contains(['\0', '\r', '\n'])
            {
                return Some(AuthSecretAction::Save {
                    var_name: final_name,
                    secret_value: self.secret_value.clone(),
                    http_update: self.http_update.clone(),
                });
            }
        }
        None
    }
}

fn render_highlighted_preview(ui: &mut egui::Ui, preview: &str, p: &Palette) {
    let mono = egui::TextStyle::Monospace.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    let mut rest = preview;
    while let Some(start) = rest.find("{{") {
        if start > 0 {
            job.append(
                &rest[..start],
                0.0,
                egui::TextFormat::simple(mono.clone(), p.text),
            );
        }
        let after = &rest[start..];
        if let Some(end_rel) = after.find("}}") {
            let end = end_rel + 2;
            job.append(
                &after[..end],
                0.0,
                egui::TextFormat::simple(mono.clone(), p.syntax.variable),
            );
            rest = &after[end..];
        } else {
            job.append(after, 0.0, egui::TextFormat::simple(mono.clone(), p.text));
            rest = "";
            break;
        }
    }
    if !rest.is_empty() {
        job.append(rest, 0.0, egui::TextFormat::simple(mono, p.text));
    }
    ui.add(egui::Label::new(job).wrap());
}

fn show_gitignore_banner(ui: &mut egui::Ui, status: GitignoreStatus, p: &Palette) {
    let (tone, icon, line2) = match status {
        GitignoreStatus::Ignored => (
            p.success,
            icons::SHIELD_CHECK,
            "Git status: .env.local is ignored by .gitignore",
        ),
        GitignoreStatus::NotIgnored => (
            p.warning,
            icons::SHIELD_ALERT,
            "Git status: .env.local is not in .gitignore — add it before committing",
        ),
        GitignoreStatus::NoGitignore => (
            p.warning,
            icons::SHIELD_ALERT,
            "No .gitignore found — keep .env.local out of version control",
        ),
    };
    let line1 = if cfg!(unix) {
        "Target: .env.local (permissions 0600)"
    } else {
        "Target: .env.local"
    };
    egui::Frame::new()
        .fill(p.adaptive_tint(tone, 24, 16))
        .corner_radius(6)
        .stroke(egui::Stroke::new(1.0, p.adaptive_tint(tone, 90, 70)))
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(icons::rich(ui.ctx(), icon).size(15.0).color(tone));
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(egui::RichText::new(line1).small().color(p.text));
                    ui.label(egui::RichText::new(line2).small().color(tone));
                });
            });
        });
}
