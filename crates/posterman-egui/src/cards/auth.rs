use super::{
    BlockId, FileCardState, PendingEdit,
    structured::{CardBodyCtx, paint_field_stroke, show_validation_hint},
};
use crate::{
    editor::{self, EditBuffer, VariableFieldConfig},
    icons,
    theme::{self, Palette},
    variable_tooltip::{self, VariableTooltip},
};
use eframe::egui;
use posterman_core::{
    auth::{
        self, ApiKeyConfig, ApiKeyLocation, AuthConfig, AuthScheme, BasicCredentials, ExpiryStatus,
        JwtInspection, SecretSlot,
    },
    env::{VarLayer, Variables},
    highlight::TokenKind,
    parser::{self, Request},
    response_ref::ResponseRef,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub struct AuthModalRequest {
    pub var_name: String,
    pub secret_value: String,
    pub auth_config: AuthConfig,
    pub slot: SecretSlot,
    pub replace_in_http: Option<(PathBuf, usize)>,
}

/// Output from rendering a card's Auth section, including whether auth is active, the managed
/// header index (so the Headers table below can render a subtle `AUTH` tag on that row), and any
/// modal request.
pub(super) struct AuthSectionOutput {
    pub has_auth: bool,
    pub managed_header_index: Option<usize>,
    pub modal_request: Option<AuthModalRequest>,
}

#[derive(Clone, Debug)]
enum ProvenanceBadge {
    EnvLocal,
    Environment(String),
    File,
    Script,
    Process,
    ResponseRef { cached: bool },
    Missing,
}

impl ProvenanceBadge {
    fn label(&self) -> String {
        match self {
            Self::EnvLocal => ".env.local".to_owned(),
            Self::Environment(name) => name.clone(),
            Self::File => "@var".to_owned(),
            Self::Script => "script".to_owned(),
            Self::Process => "process".to_owned(),
            Self::ResponseRef { cached: true } => "# @name".to_owned(),
            Self::ResponseRef { cached: false } => "Run @name".to_owned(),
            Self::Missing => "Missing".to_owned(),
        }
    }

    fn color(&self, p: &Palette) -> egui::Color32 {
        match self {
            Self::EnvLocal | Self::Environment(_) => p.success,
            Self::File | Self::Script | Self::ResponseRef { cached: true } => p.accent,
            Self::Process => p.syntax.url,
            Self::ResponseRef { cached: false } | Self::Missing => p.warning,
        }
    }
}

/// Compute the active auth config for `block_id` from `.http` (`Authorization` header) or
/// explicit `API Key` state stored in `file_state`.
pub(super) fn resolve_card_auth(
    req: &Request,
    block_id: BlockId,
    file_state: &mut FileCardState,
) -> (Option<AuthConfig>, Option<usize>) {
    if let Some(detected) = auth::detect_auth_from_request(req) {
        file_state.explicit_api_keys.remove(&block_id);
        return (Some(detected.config), detected.header_index);
    }

    let Some(mut api_cfg) = file_state.explicit_api_keys.get(&block_id).cloned() else {
        return (None, None);
    };

    let has_name_draft = file_state
        .drafts
        .get(&block_id)
        .and_then(|d| d.auth_api_key_name.as_ref())
        .is_some();

    match api_cfg.location {
        ApiKeyLocation::Header => {
            if let Some(idx) = auth::find_api_key_header_index(req, &api_cfg) {
                api_cfg.value_expr = req.headers[idx].1.clone();
                file_state
                    .explicit_api_keys
                    .insert(block_id, api_cfg.clone());
                (Some(AuthConfig::ApiKey(api_cfg)), Some(idx))
            } else if has_name_draft {
                (Some(AuthConfig::ApiKey(api_cfg)), None)
            } else {
                file_state.explicit_api_keys.remove(&block_id);
                (None, None)
            }
        }
        ApiKeyLocation::Query => {
            if let Some(val) = auth::get_query_param(&req.url, &api_cfg.name) {
                api_cfg.value_expr = val;
                file_state
                    .explicit_api_keys
                    .insert(block_id, api_cfg.clone());
                (Some(AuthConfig::ApiKey(api_cfg)), None)
            } else if has_name_draft {
                (Some(AuthConfig::ApiKey(api_cfg)), None)
            } else {
                file_state.explicit_api_keys.remove(&block_id);
                (None, None)
            }
        }
    }
}

pub(super) fn show_auth_section(
    ui: &mut egui::Ui,
    p: &Palette,
    ctx: &mut CardBodyCtx<'_>,
    req: &Request,
) -> AuthSectionOutput {
    let block_id = ctx.block_id;
    let block_index = ctx.block_index;
    let block_byte_start = ctx.block.body_bytes.start;
    let buffer_rev = ctx.buffer_rev;
    let source = ctx.source;

    let (active_auth, managed_header_index) = resolve_card_auth(req, block_id, ctx.file_state);

    let Some(current_auth) = active_auth else {
        return AuthSectionOutput {
            has_auth: false,
            managed_header_index: None,
            modal_request: None,
        };
    };

    let resolved_vars = ctx.variables.and_then(|lazy| lazy.get(source));
    let mut modal_request: Option<AuthModalRequest> = None;

    // Inspect Bearer JWT if the token resolves cleanly (either literal JWT or variable-backed).
    let (jwt_inspection, jwt_source_label) = match &current_auth {
        AuthConfig::Bearer { token_expr } => inspect_bearer_jwt(
            token_expr,
            resolved_vars,
            source,
            ctx.buffer_path,
            ctx.response_highlight.cached_responses,
        ),
        _ => (None, None),
    };

    // Header bar: AUTH [Scheme] [Provenance / Missing] ... [JWT · 42m left] [Inspect] [×]
    let scheme = current_auth.scheme();
    let scheme_color = scheme_badge_color(scheme, p);
    let summary_badges = collect_auth_badges(
        &current_auth,
        resolved_vars,
        ctx.buffer_path,
        ctx.response_highlight.cached_responses,
    );
    let missing_count = summary_badges
        .iter()
        .filter(|b| matches!(b, ProvenanceBadge::Missing))
        .count();

    let inspect_popup_id =
        egui::Id::unique(("card_auth_jwt_popover", ctx.root, ctx.buffer_path, block_id));
    let mut jwt_btn_resp: Option<egui::Response> = None;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        theme::section(ui, "Auth");
        theme::pill(ui, scheme.label(), scheme_color, p.pill_bg(scheme_color));
        if missing_count > 0 {
            let label = if missing_count == 1 {
                "1 undefined".to_owned()
            } else {
                format!("{missing_count} undefined")
            };
            theme::pill(ui, label, p.warning, p.pill_bg(p.warning));
        } else if let Some(first) = summary_badges.first() {
            let c = first.color(p);
            theme::pill(ui, first.label(), c, p.pill_bg(c));
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if theme::danger_icon_button(ui, icons::X, "Remove auth", egui::Vec2::splat(20.0), p)
                .on_hover_text("Remove authentication from this request")
                .clicked()
            {
                ctx.file_state.set_active_id(Some(block_id));
                *ctx.cursor_index =
                    ctx.file_state
                        .char_offset_for(buffer_rev, source, block_byte_start);
                ctx.file_state.explicit_api_keys.remove(&block_id);
                clear_auth_drafts(ctx.file_state, block_id);
                ctx.pending_edits.push(PendingEdit::ApplyAuth {
                    block_id,
                    previous: Some(current_auth.clone()),
                    next: None,
                });
            }

            if let Some(jwt) = &jwt_inspection {
                let (jwt_label, jwt_color) = jwt_expiry_badge(jwt);
                let pill_color = match jwt_color {
                    BadgeTone::Success => p.success,
                    BadgeTone::Danger => p.danger,
                    BadgeTone::Warning => p.warning,
                    BadgeTone::Accent => p.accent,
                };
                let resp = theme::ghost_action_button(ui, icons::EYE, &jwt_label, "Inspect JWT", p)
                    .on_hover_text("Preview decoded JWT header, claims, and expiry");
                let dot_pos = egui::pos2(resp.rect.left() - 5.0, resp.rect.center().y);
                ui.painter().circle_filled(dot_pos, 3.0, pill_color);
                jwt_btn_resp = Some(resp);
            }
        });
    });

    if let (Some(jwt), Some(btn_resp)) = (&jwt_inspection, &jwt_btn_resp) {
        egui::Popup::menu(btn_resp)
            .id(inspect_popup_id)
            .align(egui::RectAlign::BOTTOM_END)
            .gap(4.0)
            .width(320.0)
            .frame(theme::dropdown_frame(p))
            .show(|ui| {
                show_jwt_preview_popover(ui, jwt, jwt_source_label.as_deref(), p);
            });
    }

    ui.add_space(3.0);

    // Body container
    theme::card_table_frame(p)
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;

            // Scheme selector pills: Bearer | Basic | API Key
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for target_scheme in [AuthScheme::Bearer, AuthScheme::Basic, AuthScheme::ApiKey] {
                    let selected = scheme == target_scheme;
                    if scheme_tab_button(ui, target_scheme.label(), selected, p).clicked()
                        && !selected
                    {
                        ctx.file_state.set_active_id(Some(block_id));
                        *ctx.cursor_index =
                            ctx.file_state
                                .char_offset_for(buffer_rev, source, block_byte_start);
                        clear_auth_drafts(ctx.file_state, block_id);
                        let next_cfg = AuthConfig::default_for(target_scheme);
                        if let AuthConfig::ApiKey(ref api_cfg) = next_cfg {
                            ctx.file_state
                                .explicit_api_keys
                                .insert(block_id, api_cfg.clone());
                        } else {
                            ctx.file_state.explicit_api_keys.remove(&block_id);
                        }
                        ctx.pending_edits.push(PendingEdit::ApplyAuth {
                            block_id,
                            previous: Some(current_auth.clone()),
                            next: Some(next_cfg),
                        });
                    }
                }
            });

            match &current_auth {
                AuthConfig::Bearer { token_expr } => {
                    show_bearer_fields(
                        ui,
                        p,
                        ctx,
                        &current_auth,
                        token_expr,
                        resolved_vars,
                        &mut modal_request,
                    );
                }
                AuthConfig::Basic(creds) => {
                    show_basic_fields(
                        ui,
                        p,
                        ctx,
                        &current_auth,
                        creds,
                        resolved_vars,
                        &mut modal_request,
                    );
                }
                AuthConfig::ApiKey(api_cfg) => {
                    show_api_key_fields(
                        ui,
                        p,
                        ctx,
                        &current_auth,
                        api_cfg,
                        resolved_vars,
                        &mut modal_request,
                    );
                }
            }

            // Hardcoded Secret Guard banner
            if let Some(hardcoded) = current_auth.hardcoded_secret() {
                show_secret_guard_banner(
                    ui,
                    p,
                    &hardcoded,
                    &current_auth,
                    block_index,
                    ctx.buffer_path,
                    &mut modal_request,
                );
            }
        });

    AuthSectionOutput {
        has_auth: true,
        managed_header_index,
        modal_request,
    }
}

fn show_bearer_fields(
    ui: &mut egui::Ui,
    p: &Palette,
    ctx: &mut CardBodyCtx<'_>,
    current_auth: &AuthConfig,
    token_expr: &str,
    resolved_vars: Option<&Variables>,
    modal_request: &mut Option<AuthModalRequest>,
) {
    let block_id = ctx.block_id;
    let id = egui::Id::unique(("card_auth_bearer", ctx.root, ctx.buffer_path, block_id));
    let mut expr = token_expr.to_owned();

    ui.label(egui::RichText::new("Token").small().color(p.weak));
    let badge = badge_for_expr(
        &expr,
        resolved_vars,
        ctx.buffer_path,
        ctx.response_highlight.cached_responses,
    );
    let (changed, set_clicked) = show_auth_var_field(
        ui,
        p,
        AuthVarFieldParams {
            id,
            buf: &mut expr,
            hint: "{{accessToken}}",
            badge: badge.as_ref(),
            set_button_tip: "Set token in .env.local",
            ctx,
        },
    );
    if let Some(new_val) = changed {
        let next = AuthConfig::Bearer {
            token_expr: new_val,
        };
        ctx.pending_edits.push(PendingEdit::ApplyAuth {
            block_id,
            previous: Some(current_auth.clone()),
            next: Some(next),
        });
    }
    if set_clicked {
        let suggested = auth::extract_placeholder_names(token_expr)
            .into_iter()
            .next()
            .unwrap_or_else(|| "accessToken".to_owned());
        *modal_request = Some(AuthModalRequest {
            var_name: suggested,
            secret_value: String::new(),
            auth_config: current_auth.clone(),
            slot: SecretSlot::BearerToken,
            replace_in_http: None,
        });
    }
}

fn show_basic_fields(
    ui: &mut egui::Ui,
    p: &Palette,
    ctx: &mut CardBodyCtx<'_>,
    current_auth: &AuthConfig,
    creds: &BasicCredentials,
    resolved_vars: Option<&Variables>,
    modal_request: &mut Option<AuthModalRequest>,
) {
    let block_id = ctx.block_id;
    match creds {
        BasicCredentials::UserPass {
            username_expr,
            password_expr,
        } => {
            let mut user_buf = ctx
                .file_state
                .drafts
                .get(&block_id)
                .and_then(|d| d.auth_basic_user.clone())
                .unwrap_or_else(|| username_expr.clone());
            let mut pass_buf = ctx
                .file_state
                .drafts
                .get(&block_id)
                .and_then(|d| d.auth_basic_pass.clone())
                .unwrap_or_else(|| password_expr.clone());

            let avail = ui.available_width();
            let col_w = ((avail - 8.0) / 2.0).max(110.0);
            let mut next_user: Option<String> = None;
            let mut next_pass: Option<String> = None;
            let mut set_pass_clicked = false;
            let mut set_user_clicked = false;

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.allocate_ui_with_layout(
                    egui::vec2(col_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(col_w);
                        ui.label(egui::RichText::new("Username").small().color(p.weak));
                        let badge = badge_for_expr(
                            &user_buf,
                            resolved_vars,
                            ctx.buffer_path,
                            ctx.response_highlight.cached_responses,
                        );
                        let (changed, clicked) = show_auth_var_field(
                            ui,
                            p,
                            AuthVarFieldParams {
                                id: egui::Id::unique((
                                    "card_auth_basic_user",
                                    ctx.root,
                                    ctx.buffer_path,
                                    block_id,
                                )),
                                buf: &mut user_buf,
                                hint: "{{basicUser}}",
                                badge: badge.as_ref(),
                                set_button_tip: "Set username in .env.local",
                                ctx,
                            },
                        );
                        next_user = changed;
                        set_user_clicked = clicked;
                    },
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(col_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(col_w);
                        ui.label(egui::RichText::new("Password").small().color(p.weak));
                        let badge = badge_for_expr(
                            &pass_buf,
                            resolved_vars,
                            ctx.buffer_path,
                            ctx.response_highlight.cached_responses,
                        );
                        let (changed, clicked) = show_auth_var_field(
                            ui,
                            p,
                            AuthVarFieldParams {
                                id: egui::Id::unique((
                                    "card_auth_basic_pass",
                                    ctx.root,
                                    ctx.buffer_path,
                                    block_id,
                                )),
                                buf: &mut pass_buf,
                                hint: "{{basicPassword}}",
                                badge: badge.as_ref(),
                                set_button_tip: "Set password in .env.local",
                                ctx,
                            },
                        );
                        next_pass = changed;
                        set_pass_clicked = clicked;
                    },
                );
            });

            if next_user.is_some() || next_pass.is_some() {
                let u = next_user.unwrap_or(user_buf);
                let pw = next_pass.unwrap_or(pass_buf);
                let draft = ctx.file_state.drafts.entry(block_id).or_default();
                if u != u.trim() {
                    draft.auth_basic_user = Some(u.clone());
                } else {
                    draft.auth_basic_user = None;
                }
                if pw != pw.trim() {
                    draft.auth_basic_pass = Some(pw.clone());
                } else {
                    draft.auth_basic_pass = None;
                }
                let next_cfg = AuthConfig::Basic(BasicCredentials::UserPass {
                    username_expr: u.trim().to_owned(),
                    password_expr: pw.trim().to_owned(),
                });
                ctx.pending_edits.push(PendingEdit::ApplyAuth {
                    block_id,
                    previous: Some(current_auth.clone()),
                    next: Some(next_cfg),
                });
            }

            if set_pass_clicked {
                let suggested = auth::extract_placeholder_names(password_expr)
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| "basicPassword".to_owned());
                *modal_request = Some(AuthModalRequest {
                    var_name: suggested,
                    secret_value: String::new(),
                    auth_config: current_auth.clone(),
                    slot: SecretSlot::BasicPassword,
                    replace_in_http: None,
                });
            } else if set_user_clicked {
                let suggested = auth::extract_placeholder_names(username_expr)
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| "basicUser".to_owned());
                *modal_request = Some(AuthModalRequest {
                    var_name: suggested,
                    secret_value: String::new(),
                    auth_config: current_auth.clone(),
                    slot: SecretSlot::BasicUsername,
                    replace_in_http: None,
                });
            }

            ui.label(
                egui::RichText::new(
                    "Base64-encoded automatically on send · stored as variable refs only",
                )
                .small()
                .color(p.weak),
            );
        }
        BasicCredentials::Encoded { token_expr } => {
            let mut buf = token_expr.clone();
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Encoded credentials")
                        .small()
                        .color(p.weak),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("Use username & password")
                        .on_hover_text(
                            "Switch to Authorization: Basic {{basicUser}} {{basicPassword}}",
                        )
                        .clicked()
                    {
                        let next_cfg = AuthConfig::default_for(AuthScheme::Basic);
                        ctx.pending_edits.push(PendingEdit::ApplyAuth {
                            block_id,
                            previous: Some(current_auth.clone()),
                            next: Some(next_cfg),
                        });
                    }
                });
            });
            let badge = badge_for_expr(
                &buf,
                resolved_vars,
                ctx.buffer_path,
                ctx.response_highlight.cached_responses,
            );
            let (changed, set_clicked) = show_auth_var_field(
                ui,
                p,
                AuthVarFieldParams {
                    id: egui::Id::unique((
                        "card_auth_basic_encoded",
                        ctx.root,
                        ctx.buffer_path,
                        block_id,
                    )),
                    buf: &mut buf,
                    hint: "{{basicAuth}}",
                    badge: badge.as_ref(),
                    set_button_tip: "Set Basic credentials in .env.local",
                    ctx,
                },
            );
            if let Some(val) = changed {
                let next_cfg = AuthConfig::Basic(BasicCredentials::Encoded { token_expr: val });
                ctx.pending_edits.push(PendingEdit::ApplyAuth {
                    block_id,
                    previous: Some(current_auth.clone()),
                    next: Some(next_cfg),
                });
            }
            if set_clicked {
                let suggested = auth::extract_placeholder_names(token_expr)
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| "basicAuth".to_owned());
                *modal_request = Some(AuthModalRequest {
                    var_name: suggested,
                    secret_value: String::new(),
                    auth_config: current_auth.clone(),
                    slot: SecretSlot::BasicEncoded,
                    replace_in_http: None,
                });
            }
        }
    }
}

fn show_api_key_fields(
    ui: &mut egui::Ui,
    p: &Palette,
    ctx: &mut CardBodyCtx<'_>,
    current_auth: &AuthConfig,
    api_cfg: &ApiKeyConfig,
    resolved_vars: Option<&Variables>,
    modal_request: &mut Option<AuthModalRequest>,
) {
    let block_id = ctx.block_id;
    let block_byte_start = ctx.block.body_bytes.start;
    let buffer_rev = ctx.buffer_rev;
    let source = ctx.source;

    // Location toggle: Header | Query
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(egui::RichText::new("Add to").small().color(p.weak));
        for loc in [ApiKeyLocation::Header, ApiKeyLocation::Query] {
            let selected = api_cfg.location == loc;
            if scheme_tab_button(ui, loc.label(), selected, p).clicked() && !selected {
                ctx.file_state.set_active_id(Some(block_id));
                *ctx.cursor_index =
                    ctx.file_state
                        .char_offset_for(buffer_rev, source, block_byte_start);
                if let Some(d) = ctx.file_state.drafts.get_mut(&block_id) {
                    d.auth_api_key_name = None;
                }
                let mut next = api_cfg.clone();
                next.location = loc;
                if loc == ApiKeyLocation::Query && next.name == "X-API-Key" {
                    next.name = "api_key".to_owned();
                } else if loc == ApiKeyLocation::Header && next.name == "api_key" {
                    next.name = "X-API-Key".to_owned();
                }
                ctx.file_state
                    .explicit_api_keys
                    .insert(block_id, next.clone());
                ctx.pending_edits.push(PendingEdit::ApplyAuth {
                    block_id,
                    previous: Some(current_auth.clone()),
                    next: Some(AuthConfig::ApiKey(next)),
                });
            }
        }
    });

    let name_draft_before = ctx
        .file_state
        .drafts
        .get(&block_id)
        .and_then(|d| d.auth_api_key_name.clone());
    let mut name_buf = name_draft_before
        .clone()
        .unwrap_or_else(|| api_cfg.name.clone());
    let name_err_before = validate_api_key_name(&name_buf, api_cfg.location);

    let mut val_buf = api_cfg.value_expr.clone();
    let avail = ui.available_width();
    let name_w = (avail * 0.36).clamp(100.0, 210.0);
    let val_w = (avail - name_w - 8.0).max(110.0);
    let mut next_val: Option<String> = None;
    let mut set_clicked = false;
    let mut name_changed = false;
    let mut escape_revert = false;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.allocate_ui_with_layout(
            egui::vec2(name_w, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(name_w);
                ui.label(
                    egui::RichText::new(match api_cfg.location {
                        ApiKeyLocation::Header => "Header Name",
                        ApiKeyLocation::Query => "Query Param",
                    })
                    .small()
                    .color(p.weak),
                );
                let name_id = egui::Id::unique((
                    "card_auth_apikey_name",
                    ctx.root,
                    ctx.buffer_path,
                    block_id,
                ));
                let focused = ui.ctx().memory(|m| m.has_focus(name_id));
                let resp = theme::inline_input_frame_state(p, focused, name_err_before.is_some())
                    .show(ui, |ui| {
                        let mut edit = EditBuffer::new(&name_buf);
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut edit)
                                .id(name_id)
                                .font(egui::TextStyle::Monospace)
                                .frame(egui::Frame::NONE)
                                .hint_text(match api_cfg.location {
                                    ApiKeyLocation::Header => "X-API-Key",
                                    ApiKeyLocation::Query => "api_key",
                                })
                                .desired_width(f32::INFINITY),
                        );
                        if let Some(updated) = edit.into_changed() {
                            name_buf = updated;
                            name_changed = true;
                        }
                        resp
                    })
                    .inner;
                if let Some(err) = name_err_before {
                    paint_field_stroke(ui, resp.rect, p.danger);
                    let _ = resp.clone().on_hover_text(format!("{err} · Esc to revert"));
                }
                if resp.has_focus() || resp.clicked() {
                    ctx.file_state.set_active_id(Some(block_id));
                    *ctx.cursor_index =
                        ctx.file_state
                            .char_offset_for(buffer_rev, source, block_byte_start);
                }
                escape_revert = name_err_before.is_some()
                    && (resp.has_focus() || resp.lost_focus())
                    && ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                if resp.lost_focus()
                    && let Some(d) = ctx.file_state.drafts.get_mut(&block_id)
                    && d.auth_api_key_name
                        .as_deref()
                        .is_some_and(|n| validate_api_key_name(n, api_cfg.location).is_none())
                {
                    d.auth_api_key_name = None;
                }
            },
        );

        ui.allocate_ui_with_layout(
            egui::vec2(val_w, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(val_w);
                ui.label(egui::RichText::new("Value").small().color(p.weak));
                let badge = badge_for_expr(
                    &val_buf,
                    resolved_vars,
                    ctx.buffer_path,
                    ctx.response_highlight.cached_responses,
                );
                let (changed, clicked) = show_auth_var_field(
                    ui,
                    p,
                    AuthVarFieldParams {
                        id: egui::Id::unique((
                            "card_auth_apikey_val",
                            ctx.root,
                            ctx.buffer_path,
                            block_id,
                        )),
                        buf: &mut val_buf,
                        hint: "{{apiKey}}",
                        badge: badge.as_ref(),
                        set_button_tip: "Set API key in .env.local",
                        ctx,
                    },
                );
                next_val = changed;
                set_clicked = clicked;
            },
        );
    });

    if escape_revert {
        if let Some(d) = ctx.file_state.drafts.get_mut(&block_id) {
            d.auth_api_key_name = None;
        }
    } else if name_changed {
        if validate_api_key_name(&name_buf, api_cfg.location).is_some() {
            ctx.file_state
                .drafts
                .entry(block_id)
                .or_default()
                .auth_api_key_name = Some(name_buf);
        } else {
            let trimmed = name_buf.trim();
            if name_buf != trimmed {
                ctx.file_state
                    .drafts
                    .entry(block_id)
                    .or_default()
                    .auth_api_key_name = Some(name_buf.clone());
            } else if let Some(d) = ctx.file_state.drafts.get_mut(&block_id) {
                d.auth_api_key_name = None;
            }
            let mut next = api_cfg.clone();
            next.name = trimmed.to_owned();
            if let Some(v) = next_val.take() {
                next.value_expr = v;
            }
            ctx.file_state
                .explicit_api_keys
                .insert(block_id, next.clone());
            ctx.pending_edits.push(PendingEdit::ApplyAuth {
                block_id,
                previous: Some(current_auth.clone()),
                next: Some(AuthConfig::ApiKey(next)),
            });
        }
    } else if let Some(v) = next_val {
        let mut next = api_cfg.clone();
        next.value_expr = v;
        ctx.file_state
            .explicit_api_keys
            .insert(block_id, next.clone());
        ctx.pending_edits.push(PendingEdit::ApplyAuth {
            block_id,
            previous: Some(current_auth.clone()),
            next: Some(AuthConfig::ApiKey(next)),
        });
    }

    if let Some(err) = ctx
        .file_state
        .drafts
        .get(&block_id)
        .and_then(|d| d.auth_api_key_name.as_deref())
        .and_then(|n| validate_api_key_name(n, api_cfg.location))
    {
        show_validation_hint(ui, &format!("{err} · Esc to revert"), p.danger);
    }

    if set_clicked {
        let suggested = auth::extract_placeholder_names(&api_cfg.value_expr)
            .into_iter()
            .next()
            .unwrap_or_else(|| auth::suggest_secret_var_name(&api_cfg.name));
        *modal_request = Some(AuthModalRequest {
            var_name: suggested,
            secret_value: String::new(),
            auth_config: current_auth.clone(),
            slot: SecretSlot::ApiKeyValue,
            replace_in_http: None,
        });
    }
}

struct AuthVarFieldParams<'a, 'b> {
    id: egui::Id,
    buf: &'a mut String,
    hint: &'a str,
    badge: Option<&'a ProvenanceBadge>,
    set_button_tip: &'a str,
    ctx: &'a mut CardBodyCtx<'b>,
}

fn show_auth_var_field(
    ui: &mut egui::Ui,
    p: &Palette,
    params: AuthVarFieldParams<'_, '_>,
) -> (Option<String>, bool) {
    let AuthVarFieldParams {
        id,
        buf,
        hint,
        badge,
        set_button_tip,
        ctx,
    } = params;

    let focused = ui.ctx().memory(|m| m.has_focus(id));
    let mut changed: Option<String> = None;
    let mut set_clicked = false;
    let block_id = ctx.block_id;
    let block_byte_start = ctx.block.body_bytes.start;
    let buffer_rev = ctx.buffer_rev;
    let source = ctx.source;

    let cache_entry = ctx.caches.entry(id).or_default();
    cache_entry.0 = ctx.current_frame;
    let cache = &mut cache_entry.1;

    let badge_w = badge
        .map(|b| theme::pill_size(ui, &b.label()).x + 6.0)
        .unwrap_or(0.0);
    let set_btn_w = 104.0;

    theme::inline_input_frame(p, focused).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            let field_w = (ui.available_width() - badge_w - set_btn_w - 10.0).max(70.0);
            let mut edit_buf = EditBuffer::new(buf.as_str());
            let out = editor::show_variable_singleline(
                ui,
                &mut edit_buf,
                cache,
                VariableFieldConfig {
                    id,
                    base_kind: TokenKind::Plain,
                    known: ctx.known,
                    known_rev: Some(ctx.known_rev),
                    responses: Some(ctx.response_highlight),
                    responses_rev: Some(ctx.responses_rev),
                    hint_text: hint,
                    desired_width: field_w,
                    frame: false,
                },
            );
            if let Some(vars) = ctx.variables {
                variable_tooltip::show(
                    ui,
                    &out,
                    cache,
                    edit_buf.as_str(),
                    VariableTooltip {
                        variables: vars,
                        file_source: source,
                        current_file: ctx.buffer_path,
                        cached_responses: ctx.response_highlight.cached_responses,
                    },
                );
            }
            if out.response.has_focus() || out.response.clicked() {
                ctx.file_state.set_active_id(Some(block_id));
                *ctx.cursor_index =
                    ctx.file_state
                        .char_offset_for(buffer_rev, source, block_byte_start);
            }
            changed = edit_buf.into_changed();

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if theme::ghost_action_button(
                    ui,
                    icons::KEY_ROUND,
                    "Set in .env.local",
                    set_button_tip,
                    p,
                )
                .on_hover_text(set_button_tip)
                .clicked()
                {
                    set_clicked = true;
                }
                if let Some(badge) = badge {
                    let c = badge.color(p);
                    theme::pill(ui, badge.label(), c, p.pill_bg(c));
                }
            });
        });
    });

    (changed, set_clicked)
}

fn show_secret_guard_banner(
    ui: &mut egui::Ui,
    p: &Palette,
    hardcoded: &auth::HardcodedSecret,
    current_auth: &AuthConfig,
    block_index: usize,
    buffer_path: &Path,
    modal_request: &mut Option<AuthModalRequest>,
) {
    egui::Frame::new()
        .fill(p.adaptive_tint(p.warning, 26, 18))
        .corner_radius(6)
        .stroke(egui::Stroke::new(1.0, p.adaptive_tint(p.warning, 100, 80)))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new("Move to .env.local…")
                                    .small()
                                    .strong()
                                    .color(p.on_accent),
                            )
                            .fill(p.warning)
                            .stroke(egui::Stroke::NONE)
                            .corner_radius(5.0),
                        )
                        .on_hover_text(
                            "Save this credential into .env.local and replace the literal in .http with {{variable}}",
                        )
                        .clicked()
                    {
                        *modal_request = Some(AuthModalRequest {
                            var_name: hardcoded.suggested_var.clone(),
                            secret_value: hardcoded.literal_value.clone(),
                            auth_config: current_auth.clone(),
                            slot: hardcoded.slot,
                            replace_in_http: Some((buffer_path.to_path_buf(), block_index)),
                        });
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(
                            icons::rich(ui.ctx(), icons::SHIELD_ALERT)
                                .size(13.5)
                                .color(p.warning),
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(
                                    "Hardcoded secret detected in .http — Move to .env.local to keep credentials out of Git",
                                )
                                .small()
                                .color(p.warning),
                            )
                            .wrap(),
                        );
                    });
                });
            });
        });
}

fn validate_api_key_name(raw: &str, location: ApiKeyLocation) -> Option<&'static str> {
    let trimmed = raw.trim();
    match location {
        ApiKeyLocation::Header => parser::validate_header_name(trimmed),
        ApiKeyLocation::Query => {
            if trimmed.is_empty() {
                Some("Query parameter name cannot be empty")
            } else if trimmed.chars().any(char::is_whitespace) {
                Some("Query parameter name cannot contain spaces")
            } else if trimmed.contains(['?', '&', '=', '#']) {
                Some("Query parameter name cannot contain ?, &, =, or #")
            } else {
                None
            }
        }
    }
}

fn scheme_tab_button(
    ui: &mut egui::Ui,
    label: &str,
    selected: bool,
    p: &Palette,
) -> egui::Response {
    let text_font = egui::FontId::proportional(11.5);
    let galley = theme::galley(ui, label, &text_font, egui::Color32::PLACEHOLDER);
    let size = galley.size() + egui::vec2(16.0, 8.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let bg = if selected {
        p.active_tint(p.accent)
    } else if response.hovered() {
        p.surface_hover()
    } else {
        p.panel
    };
    let fg = if selected {
        p.accent
    } else if response.hovered() {
        p.text
    } else {
        p.weak
    };
    let stroke = if selected {
        egui::Stroke::new(1.0, p.tint(p.accent, 110))
    } else {
        egui::Stroke::new(1.0, p.border)
    };
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(6),
        bg,
        stroke,
        egui::StrokeKind::Inside,
    );
    theme::paint_focus_ring(
        ui.painter(),
        rect,
        egui::CornerRadius::same(6),
        &response,
        p,
    );
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, fg);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
    });
    response
}

fn scheme_badge_color(scheme: AuthScheme, p: &Palette) -> egui::Color32 {
    match scheme {
        AuthScheme::Bearer => p.accent,
        AuthScheme::Basic => p.syntax.url,
        AuthScheme::ApiKey => p.warning,
    }
}

fn badge_for_expr(
    expr: &str,
    variables: Option<&Variables>,
    current_file: &Path,
    cached_responses: &BTreeSet<(PathBuf, String)>,
) -> Option<ProvenanceBadge> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(inner) = trimmed
        .strip_prefix("{{")
        .and_then(|s| s.strip_suffix("}}"))
        && let Ok(Some(reference)) = ResponseRef::parse(inner.trim())
    {
        let target = reference.target_file(current_file);
        let cached = cached_responses.contains(&(target.to_path_buf(), reference.request_id));
        return Some(ProvenanceBadge::ResponseRef { cached });
    }
    let vars_in_expr = auth::extract_placeholder_names(trimmed);
    let first = vars_in_expr.first()?;
    let vars = variables?;
    match vars.get(first) {
        Some(resolved) => Some(match &resolved.layer {
            VarLayer::Local => ProvenanceBadge::EnvLocal,
            VarLayer::Environment(path) => {
                let stem = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                ProvenanceBadge::Environment(stem)
            }
            VarLayer::File => ProvenanceBadge::File,
            VarLayer::Script => ProvenanceBadge::Script,
            VarLayer::Process => ProvenanceBadge::Process,
        }),
        None => Some(ProvenanceBadge::Missing),
    }
}

fn collect_auth_badges(
    config: &AuthConfig,
    variables: Option<&Variables>,
    current_file: &Path,
    cached_responses: &BTreeSet<(PathBuf, String)>,
) -> Vec<ProvenanceBadge> {
    let exprs: Vec<&str> = match config {
        AuthConfig::Bearer { token_expr } => vec![token_expr.as_str()],
        AuthConfig::Basic(BasicCredentials::UserPass {
            username_expr,
            password_expr,
        }) => vec![username_expr.as_str(), password_expr.as_str()],
        AuthConfig::Basic(BasicCredentials::Encoded { token_expr }) => vec![token_expr.as_str()],
        AuthConfig::ApiKey(cfg) => vec![cfg.value_expr.as_str()],
    };
    let mut out = Vec::new();
    for expr in exprs {
        for var_name in auth::extract_placeholder_names(expr) {
            if let Some(vars) = variables
                && vars.get(&var_name).is_none()
            {
                out.push(ProvenanceBadge::Missing);
                continue;
            }
            if let Some(badge) = badge_for_expr(
                &format!("{{{{{var_name}}}}}"),
                variables,
                current_file,
                cached_responses,
            ) {
                out.push(badge);
            }
        }
        if auth::extract_placeholder_names(expr).is_empty()
            && let Some(badge) = badge_for_expr(expr, variables, current_file, cached_responses)
        {
            out.push(badge);
        }
    }
    out
}

fn clear_auth_drafts(file_state: &mut FileCardState, block_id: BlockId) {
    if let Some(d) = file_state.drafts.get_mut(&block_id) {
        d.auth_basic_user = None;
        d.auth_basic_pass = None;
        d.auth_api_key_name = None;
    }
}

fn inspect_bearer_jwt(
    token_expr: &str,
    variables: Option<&Variables>,
    _source: &str,
    current_file: &Path,
    cached_responses: &BTreeSet<(PathBuf, String)>,
) -> (Option<JwtInspection>, Option<String>) {
    let trimmed = token_expr.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    if !trimmed.contains("{{") {
        return (auth::inspect_jwt(trimmed), Some("Literal in .http".into()));
    }
    let vars_in_expr = auth::extract_placeholder_names(trimmed);
    if vars_in_expr.is_empty() {
        let _ = (current_file, cached_responses);
        return (None, None);
    }
    let Some(vars) = variables else {
        return (None, None);
    };
    let Ok(resolved) = vars.interpolate(trimmed) else {
        return (None, None);
    };
    let source_label =
        vars_in_expr
            .first()
            .and_then(|name| vars.get(name))
            .map(|entry| match &entry.layer {
                VarLayer::Local => ".env.local".to_owned(),
                VarLayer::Environment(path) => posterman_core::fs_safe::format_posix_path(path),
                VarLayer::File => "@var in .http".to_owned(),
                VarLayer::Script => "Script session".to_owned(),
                VarLayer::Process => "Process env".to_owned(),
            });
    (auth::inspect_jwt(&resolved), source_label)
}

#[derive(Clone, Copy)]
enum BadgeTone {
    Success,
    Danger,
    Warning,
    Accent,
}

fn jwt_expiry_badge(jwt: &JwtInspection) -> (String, BadgeTone) {
    let now = auth::current_epoch_secs();
    match jwt.expiry_status(now) {
        ExpiryStatus::Valid { remaining_secs } => (
            format!(
                "JWT · {} left",
                auth::format_relative_duration(remaining_secs)
            ),
            BadgeTone::Success,
        ),
        ExpiryStatus::Expired { ago_secs } => (
            format!(
                "JWT · Expired {} ago",
                auth::format_relative_duration(ago_secs)
            ),
            BadgeTone::Danger,
        ),
        ExpiryStatus::NotYetValid { starts_in_secs } => (
            format!(
                "JWT · Starts in {}",
                auth::format_relative_duration(starts_in_secs)
            ),
            BadgeTone::Warning,
        ),
        ExpiryStatus::NoExpiry => ("JWT".to_owned(), BadgeTone::Accent),
    }
}

fn show_jwt_preview_popover(
    ui: &mut egui::Ui,
    jwt: &JwtInspection,
    source_label: Option<&str>,
    p: &Palette,
) {
    ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
    let now = auth::current_epoch_secs();
    let (status_text, status_color) = match jwt.expiry_status(now) {
        ExpiryStatus::Valid { .. } => ("Valid", p.success),
        ExpiryStatus::Expired { .. } => ("Expired", p.danger),
        ExpiryStatus::NotYetValid { .. } => ("Not yet valid", p.warning),
        ExpiryStatus::NoExpiry => ("No expiry", p.weak),
    };

    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(6, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("JWT Preview").strong().color(p.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    theme::pill(ui, status_text, status_color, p.pill_bg(status_color));
                });
            });
            ui.add_space(2.0);
            theme::hairline(ui, p);
            ui.add_space(4.0);

            if let Some(sub) = jwt.claim("sub") {
                popover_kv(ui, "sub", sub, p);
            }
            if let Some(iss) = jwt.claim("iss") {
                popover_kv(ui, "iss", iss, p);
            }
            if let Some(exp) = jwt.exp_epoch {
                let ts = auth::format_utc_timestamp(exp);
                let rel = match jwt.expiry_status(now) {
                    ExpiryStatus::Valid { remaining_secs } => {
                        format!(
                            "{ts} ({} left)",
                            auth::format_relative_duration(remaining_secs)
                        )
                    }
                    ExpiryStatus::Expired { ago_secs } => {
                        format!("{ts} ({} ago)", auth::format_relative_duration(ago_secs))
                    }
                    _ => ts,
                };
                popover_kv(ui, "exp", &rel, p);
            }
            if !jwt.scopes.is_empty() {
                popover_kv(ui, "scope", &jwt.scopes.join(" "), p);
            }
            if let Some(alg) = &jwt.alg {
                popover_kv(ui, "alg", &format!("Unverified locally · {alg}"), p);
            }

            if let Some(src) = source_label {
                ui.add_space(2.0);
                theme::hairline(ui, p);
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.label(
                        icons::rich(ui.ctx(), icons::FILE_KEY)
                            .size(11.5)
                            .color(p.weak),
                    );
                    ui.label(
                        egui::RichText::new(format!("Source: {src}"))
                            .small()
                            .color(p.weak),
                    );
                });
            }
        });
}

fn popover_kv(ui: &mut egui::Ui, key: &str, value: &str, p: &Palette) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(48.0, 16.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(egui::RichText::new(key).small().monospace().color(p.weak));
            },
        );
        ui.add(
            egui::Label::new(egui::RichText::new(value).small().monospace().color(p.text))
                .truncate(),
        );
    });
}
