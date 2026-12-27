use super::{
    CardBlockView, CardFrameState, CardRenderEnv, PendingEdit, headers_table::show_headers_table,
};
use crate::{
    editor::{self, EditBuffer, HighlightCache, SliceConfig, SliceSyntax, VariableFieldConfig},
    icons,
    theme::{self, Palette},
    variable_tooltip::{self, VariableTooltip},
};
use eframe::egui;
use reqdeck_core::{
    highlight::TokenKind,
    parser::{self, Request, STANDARD_METHODS, is_write_method},
    response_format::headers_json_content_type,
};
use std::collections::HashMap;

pub(super) fn validate_url_draft(raw: &str) -> Option<&'static str> {
    reqdeck_core::parser::validate_request_url(raw)
}

pub(super) fn validate_header_name(raw: &str) -> Option<&'static str> {
    reqdeck_core::parser::validate_header_name(raw)
}

#[derive(Default)]
pub(super) struct BlockEditDraft {
    /// Transient URL while the user clears or types whitespace mid-edit.
    pub url: Option<String>,
    /// Transient header names keyed by header row index (empty / invalid / trailing whitespace).
    pub header_names: HashMap<usize, String>,
    /// Transient header values keyed by header row index (leading/trailing whitespace mid-typing).
    pub header_values: HashMap<usize, String>,
    /// Pending new header row added via `+ Header` before a valid non-empty name is typed.
    pub pending_header: Option<(String, String)>,
    /// Request focus on the pending header's Name field on the next render.
    pub focus_pending_header: bool,
    /// Request focus on the request Body field right after clicking `+ Body`.
    pub focus_body: bool,
    /// Transient body text carrying trailing newlines/whitespace while the Body field is
    /// being edited (the saved body never includes them).
    pub body: Option<String>,
}

impl BlockEditDraft {
    /// Remove the draft entries for `removed` and shift indices above it down by 1 so
    /// unsaved drafts on other headers in the same card remain intact.
    pub(super) fn remove_header_at(&mut self, removed: usize) {
        self.header_names = self
            .header_names
            .drain()
            .filter_map(|(k, v)| match k.cmp(&removed) {
                std::cmp::Ordering::Less => Some((k, v)),
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some((k - 1, v)),
            })
            .collect();
        self.header_values = self
            .header_values
            .drain()
            .filter_map(|(k, v)| match k.cmp(&removed) {
                std::cmp::Ordering::Less => Some((k, v)),
                std::cmp::Ordering::Equal => None,
                std::cmp::Ordering::Greater => Some((k - 1, v)),
            })
            .collect();
    }
}

pub(super) struct CardMultilineField<'a> {
    pub editor_id: egui::Id,
    pub hscroll_id: egui::Id,
    pub syntax: SliceSyntax,
    pub initial: &'a str,
    pub min_rows: usize,
    pub hint_text: Option<&'a str>,
    pub env: CardRenderEnv<'a>,
}

pub(super) struct CardMultilineOutput {
    pub text_edit: egui::text_edit::TextEditOutput,
    pub changed: Option<String>,
}

/// Strip a single trailing `\n` when the slice is followed by more text in `source` so the
/// editor doesn't show a phantom trailing empty line, returning `(slice, trimmed_nl)`.
pub(super) fn trim_trailing_block_newline(
    source: &str,
    bytes: std::ops::Range<usize>,
) -> (&str, bool) {
    let has_following = bytes.end < source.len();
    let raw_slice = &source[bytes];
    if has_following {
        match raw_slice.strip_suffix('\n') {
            Some(stripped) => (stripped, true),
            None => (raw_slice, false),
        }
    } else {
        (raw_slice, false)
    }
}

/// Shared framed, horizontally-scrollable, syntax-highlighted multiline editor with variable
/// hover tooltips used by request body, malformed card, and preamble cards.
pub(super) fn show_card_multiline_field(
    ui: &mut egui::Ui,
    p: &Palette,
    caches: &mut HashMap<egui::Id, (u64, HighlightCache)>,
    field: CardMultilineField<'_>,
) -> CardMultilineOutput {
    let mut edit_buf = EditBuffer::new(field.initial);
    let line_count = field.initial.bytes().filter(|&b| b == b'\n').count() + 1;
    let editor_focused = ui.ctx().memory(|mem| mem.has_focus(field.editor_id));
    let entry = caches.entry(field.editor_id).or_default();
    entry.0 = field.env.current_frame;
    let cache = &mut entry.1;
    let text_edit = theme::card_field_frame_focused(p, editor_focused)
        .show(ui, |ui| {
            egui::ScrollArea::horizontal()
                .id_salt(field.hscroll_id)
                .max_width(ui.available_width())
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    editor::show_slice(
                        ui,
                        &mut edit_buf,
                        cache,
                        SliceConfig {
                            syntax: field.syntax,
                            id: field.editor_id,
                            known: field.env.known,
                            known_rev: Some(field.env.known_rev),
                            responses: Some(field.env.response_highlight),
                            responses_rev: Some(field.env.responses_rev),
                            desired_rows: line_count.max(field.min_rows),
                            hint_text: field.hint_text,
                        },
                    )
                })
                .inner
        })
        .inner;
    if let Some(vars) = field.env.variables {
        variable_tooltip::show(
            ui,
            &text_edit,
            cache,
            edit_buf.as_str(),
            VariableTooltip {
                variables: vars,
                file_source: field.env.source,
                current_file: field.env.buffer_path,
                cached_responses: field.env.response_highlight.cached_responses,
            },
        );
    }
    CardMultilineOutput {
        text_edit,
        changed: edit_buf.into_changed(),
    }
}

pub(super) fn show_structured_card_body(
    ui: &mut egui::Ui,
    p: &Palette,
    env: CardRenderEnv<'_>,
    state: &mut CardFrameState<'_>,
    card: CardBlockView<'_>,
    req: &Request,
) {
    show_method_and_url(ui, p, env, state, card, req);
    ui.add_space(6.0);
    show_headers_table(ui, p, env, state, card, req);
    ui.add_space(6.0);
    show_request_body(ui, p, env, state, card, req);
}

fn show_method_and_url(
    ui: &mut egui::Ui,
    p: &Palette,
    env: CardRenderEnv<'_>,
    state: &mut CardFrameState<'_>,
    card: CardBlockView<'_>,
    req: &Request,
) {
    let block_id = card.block_id;
    let block_byte_start = card.block.body_bytes.start;

    // 1. Unified Method selector + URL input bar (`[METHOD ⌄ | URL]`).
    let url_error_before = state
        .file_state
        .drafts
        .get(&block_id)
        .and_then(|d| d.url.as_deref())
        .and_then(validate_url_draft);
    let url_id = egui::Id::unique(("card_url", env.root, env.buffer_path, block_id));
    let url_focused = ui.ctx().memory(|mem| mem.has_focus(url_id));
    let bar_stroke = if url_error_before.is_some() {
        p.danger
    } else if url_focused {
        p.accent
    } else {
        p.border
    };
    let mut new_method: Option<String> = None;
    let method_color = theme::method_color(&req.method, p);

    let (combo_resp, url_output, url_changed) = egui::Frame::new()
        .fill(p.text_edit)
        .corner_radius(7)
        .stroke(egui::Stroke::new(1.0, bar_stroke))
        .inner_margin(egui::Margin::same(0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;

                // Left tinted segment for the HTTP method selector.
                let combo_resp = egui::Frame::new()
                    .fill(p.adaptive_tint(method_color, 20, 14))
                    .corner_radius(egui::CornerRadius {
                        nw: 6,
                        sw: 6,
                        ne: 0,
                        se: 0,
                    })
                    .inner_margin(egui::Margin::symmetric(3, 2))
                    .show(ui, |ui| {
                        ui.scope(|ui| {
                            let widgets = &mut ui.style_mut().visuals.widgets;
                            widgets.inactive.bg_fill = egui::Color32::TRANSPARENT;
                            widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
                            widgets.inactive.bg_stroke = egui::Stroke::NONE;
                            widgets.hovered.bg_fill = p.surface_hover();
                            widgets.hovered.bg_stroke = egui::Stroke::NONE;
                            widgets.active.bg_fill = p.widget_active;
                            widgets.active.bg_stroke = egui::Stroke::NONE;
                            widgets.open.bg_fill = p.surface_hover();
                            widgets.open.bg_stroke = egui::Stroke::NONE;

                            egui::ComboBox::from_id_salt((
                                "card_method",
                                env.root,
                                env.buffer_path,
                                block_id,
                            ))
                            .width(82.0)
                            .selected_text(
                                egui::RichText::new(&req.method)
                                    .monospace()
                                    .strong()
                                    .color(method_color),
                            )
                            .show_ui(ui, |ui| {
                                for &method in STANDARD_METHODS {
                                    let color = theme::method_color(method, p);
                                    let selected = req.method == method;
                                    if ui
                                        .selectable_label(
                                            selected,
                                            egui::RichText::new(method)
                                                .monospace()
                                                .strong()
                                                .color(color),
                                        )
                                        .clicked()
                                        && !selected
                                    {
                                        new_method = Some(method.to_owned());
                                    }
                                }
                                if !STANDARD_METHODS
                                    .iter()
                                    .any(|&m| m.eq_ignore_ascii_case(&req.method))
                                {
                                    let color = theme::method_color(&req.method, p);
                                    let _ = ui.selectable_label(
                                        true,
                                        egui::RichText::new(&req.method)
                                            .monospace()
                                            .strong()
                                            .color(color),
                                    );
                                }
                            })
                            .response
                        })
                        .inner
                    })
                    .inner;
                ui.ctx().accesskit_node_builder(combo_resp.id, |builder| {
                    builder.set_label("HTTP method");
                });

                // Crisp 1px vertical divider between method cap and URL input.
                let sep_h = (combo_resp.rect.height() + 4.0).max(26.0);
                let (sep_rect, _) =
                    ui.allocate_exact_size(egui::vec2(1.0, sep_h), egui::Sense::hover());
                ui.painter().vline(
                    sep_rect.center().x,
                    sep_rect.y_range(),
                    egui::Stroke::new(1.0, p.border),
                );

                // Right URL input segment.
                let url_outer_w = ui.available_width().max(120.0);
                let url_cache_entry = state.caches.entry(url_id).or_default();
                url_cache_entry.0 = env.current_frame;
                let url_cache = &mut url_cache_entry.1;
                let initial_url = state
                    .file_state
                    .drafts
                    .get(&block_id)
                    .and_then(|d| d.url.as_deref())
                    .unwrap_or(req.url.as_str());
                let mut url_buf = EditBuffer::new(initial_url);
                let url_output = egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(8, 2))
                    .show(ui, |ui| {
                        editor::show_variable_singleline(
                            ui,
                            &mut url_buf,
                            url_cache,
                            VariableFieldConfig {
                                id: url_id,
                                base_kind: TokenKind::Url,
                                known: env.known,
                                known_rev: Some(env.known_rev),
                                responses: Some(env.response_highlight),
                                responses_rev: Some(env.responses_rev),
                                hint_text: "Request URL…",
                                desired_width: (url_outer_w - 16.0).max(104.0),
                                frame: false,
                            },
                        )
                    })
                    .inner;
                (combo_resp, url_output, url_buf.into_changed())
            })
            .inner
        })
        .inner;

    if combo_resp.clicked() || combo_resp.gained_focus() {
        state.activate_block(env, block_id, block_byte_start);
    }
    if let Some(method) = new_method {
        state.activate_block(env, block_id, block_byte_start);
        state
            .pending_edits
            .push(PendingEdit::SetMethod { block_id, method });
    }

    if let Some(vars) = env.variables {
        let current_url = url_changed.as_deref().unwrap_or_else(|| {
            state
                .file_state
                .drafts
                .get(&block_id)
                .and_then(|d| d.url.as_deref())
                .unwrap_or(req.url.as_str())
        });
        let url_cache = &state
            .caches
            .get(&url_id)
            .expect("url highlight cache initialized above")
            .1;
        variable_tooltip::show(
            ui,
            &url_output,
            url_cache,
            current_url,
            VariableTooltip {
                variables: vars,
                file_source: env.source,
                current_file: env.buffer_path,
                cached_responses: env.response_highlight.cached_responses,
            },
        );
    }

    let url_resp = if let Some(err) = url_error_before {
        ui.ctx().accesskit_node_builder(url_id, |node| {
            node.set_label("Request URL…");
        });
        url_output
            .response
            .response
            .on_hover_text(format!("{err} · press Esc to revert"))
    } else {
        url_output.response.response
    };

    if url_resp.gained_focus() || url_resp.clicked() {
        state.activate_block(env, block_id, block_byte_start);
    }
    if *state.pending_focus_block == Some(block_id) {
        url_resp.request_focus();
        url_resp.scroll_to_me(Some(egui::Align::Center));
        *state.pending_focus_block = None;
    } else if *state.focus_editor && card.is_active {
        url_resp.request_focus();
        *state.focus_editor = false;
    }

    let escape_revert = url_error_before.is_some()
        && (url_resp.has_focus() || url_resp.lost_focus())
        && ui
            .ctx()
            .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if escape_revert {
        if let Some(draft) = state.file_state.drafts.get_mut(&block_id) {
            draft.url = None;
        }
    } else if let Some(url_text) = url_changed {
        if validate_url_draft(&url_text).is_some() {
            state.file_state.drafts.entry(block_id).or_default().url = Some(url_text);
        } else {
            let trimmed = url_text.trim();
            if url_text != trimmed {
                state.file_state.drafts.entry(block_id).or_default().url = Some(url_text.clone());
            } else if let Some(draft) = state.file_state.drafts.get_mut(&block_id) {
                draft.url = None;
            }
            state.pending_edits.push(PendingEdit::SetUrl {
                block_id,
                url: trimmed.to_owned(),
            });
        }
    }
    if url_resp.lost_focus()
        && let Some(draft) = state.file_state.drafts.get_mut(&block_id)
        && draft
            .url
            .as_deref()
            .is_some_and(|u| validate_url_draft(u).is_none())
    {
        draft.url = None;
    }
    if let Some(err) = state
        .file_state
        .drafts
        .get(&block_id)
        .and_then(|d| d.url.as_deref())
        .and_then(validate_url_draft)
    {
        show_validation_hint(ui, &format!("{err} · Esc to revert"), p.danger);
    }
}

fn show_request_body(
    ui: &mut egui::Ui,
    p: &Palette,
    env: CardRenderEnv<'_>,
    state: &mut CardFrameState<'_>,
    card: CardBlockView<'_>,
    req: &Request,
) {
    let block_id = card.block_id;
    let block_byte_start = card.block.body_bytes.start;

    let editable_body = parser::editable_request_body(env.source, card.block);
    let has_body = editable_body.is_some();
    let show_body =
        has_body || is_write_method(&req.method) || state.file_state.is_id_body_shown(block_id);
    let json_content_type = headers_json_content_type(&req.headers);

    if show_body {
        let initial_body = state
            .file_state
            .drafts
            .get(&block_id)
            .and_then(|d| d.body.as_deref())
            .or(editable_body)
            .unwrap_or("");
        let multipart_boundary = reqdeck_core::body::extract_multipart_boundary(&req.headers);
        let body_kind = reqdeck_core::body::classify_body(&req.headers, Some(initial_body));

        ui.horizontal(|ui| {
            theme::section(ui, "Body");
            let pill_label = match body_kind {
                reqdeck_core::body::BodyKind::Json => Some("JSON"),
                reqdeck_core::body::BodyKind::Multipart => Some("Multipart"),
                reqdeck_core::body::BodyKind::BinaryFile => Some("Binary"),
                reqdeck_core::body::BodyKind::TemplateFile => Some("File"),
                reqdeck_core::body::BodyKind::Empty | reqdeck_core::body::BodyKind::Text => None,
            };
            if let Some(label) = pill_label {
                theme::pill(ui, label, p.accent, p.pill_bg(p.accent));
            }
        });
        ui.add_space(2.0);

        let body_out = show_card_multiline_field(
            ui,
            p,
            state.caches,
            CardMultilineField {
                editor_id: egui::Id::unique((
                    "card_body_editor",
                    env.root,
                    env.buffer_path,
                    block_id,
                )),
                hscroll_id: egui::Id::unique((
                    "card_body_hscroll",
                    env.root,
                    env.buffer_path,
                    block_id,
                )),
                syntax: SliceSyntax::Body {
                    json_content_type,
                    multipart_boundary,
                },
                initial: initial_body,
                min_rows: 3,
                hint_text: Some("Request body…"),
                env,
            },
        );
        let output = body_out.text_edit;

        if state
            .file_state
            .drafts
            .get_mut(&block_id)
            .is_some_and(|d| std::mem::take(&mut d.focus_body))
        {
            output.response.request_focus();
        }
        if output.response.gained_focus() || output.response.clicked() {
            state.activate_block(env, block_id, block_byte_start);
        }

        if output.response.lost_focus()
            && let Some(draft) = state.file_state.drafts.get_mut(&block_id)
        {
            draft.body = None;
        }

        if let Some(body_text) = body_out.changed {
            let trimmed = parser::trim_trailing_body_whitespace(&body_text);
            if trimmed.is_empty() {
                state.file_state.set_id_body_shown(block_id);
            }
            let new_body = trimmed.to_owned();
            let draft = state.file_state.drafts.entry(block_id).or_default();
            draft.body = (body_text != new_body).then_some(body_text);
            state
                .pending_edits
                .push(PendingEdit::SetBody { block_id, new_body });
        }
    } else {
        ui.horizontal(|ui| {
            theme::section(ui, "Body");
            ui.label(egui::RichText::new("None").small().color(p.weak));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::ghost_action_button(ui, icons::PLUS, "Body", "+ Body", p)
                    .on_hover_text("Add a request body")
                    .clicked()
                {
                    state.activate_block(env, block_id, block_byte_start);
                    state.file_state.set_id_body_shown(block_id);
                    state
                        .file_state
                        .drafts
                        .entry(block_id)
                        .or_default()
                        .focus_body = true;
                }
            });
        });
    }
}

pub(super) fn paint_field_stroke(ui: &egui::Ui, rect: egui::Rect, color: egui::Color32) {
    ui.painter().rect_stroke(
        rect.expand2(egui::vec2(2.0, 0.0)),
        egui::CornerRadius::same(4),
        egui::Stroke::new(1.0, color),
        egui::StrokeKind::Inside,
    );
}

pub(super) fn show_validation_hint(ui: &mut egui::Ui, message: &str, color: egui::Color32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        ui.label(
            icons::rich(ui.ctx(), icons::ALERT_CIRCLE)
                .size(11.0)
                .color(color),
        );
        ui.label(egui::RichText::new(message).small().color(color));
    });
}

pub(super) fn show_malformed_card_body(
    ui: &mut egui::Ui,
    p: &Palette,
    env: CardRenderEnv<'_>,
    state: &mut CardFrameState<'_>,
    card: CardBlockView<'_>,
    err: &str,
) {
    let block_id = card.block_id;
    let block = card.block;

    ui.label(egui::RichText::new(err).small().color(p.danger));
    ui.add_space(4.0);

    let (initial_slice, trimmed_nl) =
        trim_trailing_block_newline(env.source, block.body_bytes.clone());
    let field_out = show_card_multiline_field(
        ui,
        p,
        state.caches,
        CardMultilineField {
            editor_id: egui::Id::unique(("card_editor", env.root, env.buffer_path, block_id)),
            hscroll_id: egui::Id::unique(("card_hscroll", env.root, env.buffer_path, block_id)),
            syntax: SliceSyntax::Http,
            initial: initial_slice,
            min_rows: 3,
            hint_text: None,
            env,
        },
    );
    let output = field_out.text_edit;

    if output.response.gained_focus() || output.response.clicked() {
        state.activate_block(env, block_id, block.body_bytes.start);
        if let Some(range) = output.cursor_range {
            *state.cursor_index += range.primary.index.0;
        }
    } else if card.is_active
        && output.response.has_focus()
        && let Some(range) = output.cursor_range
    {
        let prefix_chars =
            state
                .file_state
                .char_offset_for(env.buffer_rev, env.source, block.body_bytes.start);
        *state.cursor_index = prefix_chars + range.primary.index.0;
    }

    if *state.pending_focus_block == Some(block_id) {
        output.response.request_focus();
        output.response.scroll_to_me(Some(egui::Align::Center));
        *state.pending_focus_block = None;
    } else if *state.focus_editor && card.is_active {
        output.response.request_focus();
        *state.focus_editor = false;
    }

    if let Some(mut edit_text) = field_out.changed {
        if trimmed_nl {
            edit_text.push('\n');
        }
        state.pending_edits.push(PendingEdit::BlockRaw {
            block_id,
            new_body: edit_text,
        });
    }
}
