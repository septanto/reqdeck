use super::{ResponseAction, ResponseView};
use crate::{
    icons,
    theme::{self, Palette},
};
use eframe::egui;
use posterman_core::auth::{self, ExpiryStatus, JwtInspection, OAuth2TokenResponse};

impl ResponseView {
    pub(super) fn show_token_card(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
    ) -> Option<ResponseAction> {
        let mut action = None;
        let Some(token) = self
            .state
            .response
            .as_ref()
            .and_then(|r| r.oauth2_token.clone())
        else {
            theme::response_card_frame(p).show(ui, |ui| {
                theme::empty_state(
                    ui,
                    Some(icons::KEY_ROUND),
                    "No OAuth2 token detected",
                    Some("JSON responses containing an access_token field appear here for inspection."),
                    None,
                    p,
                );
            });
            return None;
        };

        let revealed = self.reveal_access_token;
        let mut toggle_reveal = false;
        let has_cached_name = self.state.cached_as.is_some();

        theme::response_card_frame(p).show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(self.scoped_id("response_token"))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    theme::response_content_frame().show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;

                        // 1. OAuth2 Summary card
                        show_oauth2_summary_card(ui, &token, p);

                        // 2. Quick action buttons
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if theme::labeled_icon_button(
                                ui,
                                icons::KEY_ROUND,
                                "Save to .env.local…",
                                false,
                                true,
                                p,
                            )
                            .on_hover_text("Store access_token safely in workspace .env.local")
                            .clicked()
                            {
                                action = Some(ResponseAction::SaveTokenToEnvLocal {
                                    suggested_var: "accessToken".to_owned(),
                                    token: token.access_token.clone(),
                                });
                            }

                            let ref_tip = if has_cached_name {
                                "Copy # @name response reference ({{file#id.response.body.access_token}})"
                            } else {
                                "Add # @name <id> to this request to copy a response reference"
                            };
                            if theme::labeled_icon_button(
                                ui,
                                icons::COPY,
                                "Copy # @name ref",
                                false,
                                has_cached_name,
                                p,
                            )
                            .on_hover_text(ref_tip)
                            .clicked()
                            {
                                action = Some(ResponseAction::CopyTokenRef);
                            }
                        });

                        // 3. Masked raw token preview
                        show_masked_token_box(ui, &token, &mut toggle_reveal, revealed, p);

                        // 4. Decoded JWT Claims + Header + Signature status
                        if let Some(jwt) = &token.access_token_jwt {
                            show_jwt_details(ui, jwt, self.scoped_id("jwt_hdr_collapse"), p);
                        } else {
                            egui::Frame::new()
                                .fill(p.faint)
                                .corner_radius(6)
                                .stroke(egui::Stroke::new(1.0, p.border))
                                .inner_margin(egui::Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.label(
                                        egui::RichText::new(
                                            "Opaque access_token (not a 3-segment JWT) — claims cannot be decoded client-side.",
                                        )
                                        .small()
                                        .color(p.weak),
                                    );
                                });
                        }

                        // 5. Optional ID Token JWT
                        if let Some(id_jwt) = &token.id_token_jwt {
                            egui::CollapsingHeader::new(
                                egui::RichText::new("ID Token (JWT)").strong().color(p.text),
                            )
                            .id_salt(self.scoped_id("id_token_collapse"))
                            .default_open(false)
                            .show(ui, |ui| {
                                show_jwt_details(ui, id_jwt, self.scoped_id("id_jwt_hdr"), p);
                            });
                        }
                    });
                });
        });

        if toggle_reveal {
            self.reveal_access_token = !self.reveal_access_token;
        }

        action
    }
}

fn show_oauth2_summary_card(ui: &mut egui::Ui, token: &OAuth2TokenResponse, p: &Palette) {
    let now = auth::current_epoch_secs();
    egui::Frame::new()
        .fill(p.panel)
        .corner_radius(6)
        .stroke(egui::Stroke::new(1.0, p.border))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let type_label = token.token_type.as_deref().unwrap_or("Token");
                theme::pill(ui, type_label, p.accent, p.pill_bg(p.accent));

                if let Some(jwt) = &token.access_token_jwt {
                    let (exp_text, exp_color) = match jwt.expiry_status(now) {
                        ExpiryStatus::Valid { remaining_secs } => (
                            format!(
                                "Valid · expires in {}",
                                auth::format_relative_duration(remaining_secs)
                            ),
                            p.success,
                        ),
                        ExpiryStatus::Expired { ago_secs } => (
                            format!("Expired {} ago", auth::format_relative_duration(ago_secs)),
                            p.danger,
                        ),
                        ExpiryStatus::NotYetValid { starts_in_secs } => (
                            format!(
                                "Not yet valid · starts in {}",
                                auth::format_relative_duration(starts_in_secs)
                            ),
                            p.warning,
                        ),
                        ExpiryStatus::NoExpiry => ("JWT · no expiry".to_owned(), p.weak),
                    };
                    theme::pill(ui, exp_text, exp_color, p.pill_bg(exp_color));
                } else if let Some(expires_in) = token.expires_in {
                    let dur = auth::format_relative_duration(expires_in as i64);
                    theme::pill(
                        ui,
                        format!("expires_in · {dur}"),
                        p.success,
                        p.pill_bg(p.success),
                    );
                } else {
                    theme::pill(ui, "Opaque token", p.weak, p.subtle_pill_bg());
                }
            });

            if !token.scopes.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                    ui.label(egui::RichText::new("Scopes:").small().color(p.weak));
                    for scope in &token.scopes {
                        theme::pill(ui, scope, p.text, p.subtle_pill_bg());
                    }
                });
            }
        });
}

fn show_masked_token_box(
    ui: &mut egui::Ui,
    token: &OAuth2TokenResponse,
    toggle_reveal: &mut bool,
    revealed: bool,
    p: &Palette,
) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        egui::Frame::new()
            .fill(p.panel)
            .corner_radius(6)
            .stroke(egui::Stroke::new(1.0, p.border))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (eye_icon, eye_tip) = if revealed {
                            (icons::EYE_OFF, "Mask raw access_token")
                        } else {
                            (icons::EYE, "Reveal raw access_token")
                        };
                        if theme::icon_button(
                            ui,
                            eye_icon,
                            "Toggle token visibility",
                            revealed,
                            true,
                            p,
                        )
                        .on_hover_text(eye_tip)
                        .clicked()
                        {
                            *toggle_reveal = true;
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(
                                egui::RichText::new("access_token:")
                                    .small()
                                    .monospace()
                                    .color(p.weak),
                            );
                            let display_tok = if revealed {
                                token.access_token.as_str()
                            } else {
                                token.access_token_masked.as_str()
                            };
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(display_tok)
                                        .small()
                                        .monospace()
                                        .color(p.text),
                                )
                                .selectable(revealed)
                                .truncate(),
                            );
                        });
                    });
                });

                if let Some(rt_masked) = &token.refresh_token_masked {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(
                            egui::RichText::new("refresh_token:")
                                .small()
                                .monospace()
                                .color(p.weak),
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(rt_masked)
                                    .small()
                                    .monospace()
                                    .color(p.weak),
                            )
                            .truncate(),
                        );
                    });
                }
            });
        ui.label(
            egui::RichText::new("In-memory only · never saved to disk")
                .small()
                .color(p.weak),
        );
    });
}

fn show_jwt_details(
    ui: &mut egui::Ui,
    jwt: &JwtInspection,
    header_collapse_id: egui::Id,
    p: &Palette,
) {
    let now = auth::current_epoch_secs();
    ui.label(
        egui::RichText::new("DECODED JWT CLAIMS")
            .small()
            .strong()
            .color(p.weak),
    );
    theme::card_table_frame(p).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let avail_w = ui.available_width();
        let key_w = (avail_w * 0.24).clamp(72.0, 140.0);
        for (idx, row) in jwt.claims.iter().enumerate() {
            if idx > 0 {
                theme::hairline(ui, p);
            }
            let display_val = if let Some(epoch) = row.raw_epoch {
                let utc = auth::format_utc_timestamp(epoch);
                let delta = epoch - now;
                if delta >= 0 {
                    format!("{utc} (in {})", auth::format_relative_duration(delta))
                } else {
                    format!("{utc} ({} ago)", auth::format_relative_duration(-delta))
                }
            } else {
                row.value.clone()
            };
            theme::table_row_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(key_w, 16.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_width(key_w);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&row.key)
                                        .small()
                                        .monospace()
                                        .color(p.weak),
                                )
                                .truncate(),
                            );
                        },
                    );
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(display_val)
                                .small()
                                .monospace()
                                .color(p.text),
                        )
                        .selectable(true)
                        .wrap(),
                    );
                });
            });
        }
    });

    let alg_label = jwt.alg.as_deref().unwrap_or("unknown");
    egui::Frame::new()
        .fill(p.panel)
        .corner_radius(6)
        .stroke(egui::Stroke::new(1.0, p.border))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            egui::CollapsingHeader::new(
                egui::RichText::new(format!("JWT Header ({alg_label})"))
                    .small()
                    .strong()
                    .color(p.text),
            )
            .id_salt(header_collapse_id)
            .default_open(false)
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&jwt.header_json)
                            .small()
                            .monospace()
                            .color(p.text),
                    )
                    .selectable(true)
                    .wrap(),
                );
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Signature").small().color(p.weak));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    theme::pill(
                        ui,
                        format!("Unverified locally · {alg_label}"),
                        p.warning,
                        p.pill_bg(p.warning),
                    );
                });
            });
        });
}
