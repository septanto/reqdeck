use super::{BlockId, FileCardState, PendingEdit};
use crate::{
    editor::{self, EditBuffer, HighlightCache, SliceConfig, SliceSyntax, VariableFieldConfig},
    icons,
    theme::{self, Palette},
    variable_tooltip::{self, VariableTooltip},
};
use eframe::egui;
use posterman_core::{
    editor::SyntaxKind,
    env::Variables,
    highlight::{ResponseHighlightContext, TokenKind, headers_json_content_type},
    parser::{self, Request, RequestBlock},
};
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
};

const STANDARD_METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

fn is_write_method(method: &str) -> bool {
    matches!(
        method.to_ascii_uppercase().as_str(),
        "POST" | "PUT" | "PATCH"
    )
}

pub(super) fn validate_url_draft(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Some("URL cannot be empty")
    } else if trimmed.chars().any(char::is_whitespace) {
        Some("URL cannot contain spaces")
    } else {
        None
    }
}

pub(super) fn validate_header_name(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Some("Header name cannot be empty")
    } else if trimmed.contains(':') {
        Some("Header name cannot contain ':'")
    } else if trimmed.starts_with('#') || trimmed.starts_with("//") {
        Some("Header name cannot start with '#' or '//'")
    } else if trimmed.starts_with(['?', '&']) {
        Some("Header name cannot start with '?' or '&'")
    } else {
        None
    }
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
    pub first_line_number: usize,
    pub min_rows: usize,
    pub hint_text: Option<&'a str>,
    pub buffer_path: &'a Path,
    pub known: Option<&'a BTreeSet<String>>,
    pub known_rev: u64,
    pub variables: Option<&'a Variables>,
    pub response_highlight: ResponseHighlightContext<'a>,
    pub responses_rev: u64,
    pub current_frame: u64,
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
    entry.0 = field.current_frame;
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
                            known: field.known,
                            known_rev: Some(field.known_rev),
                            responses: Some(field.response_highlight),
                            responses_rev: Some(field.responses_rev),
                            first_line_number: field.first_line_number,
                            desired_rows: line_count.max(field.min_rows),
                            min_gutter_digits: 1,
                            show_line_numbers: false,
                            hint_text: field.hint_text,
                            frame: false,
                        },
                    )
                })
                .inner
        })
        .inner;
    if let Some(vars) = field.variables {
        variable_tooltip::show(
            ui,
            &text_edit,
            cache,
            edit_buf.as_str(),
            VariableTooltip {
                variables: vars,
                current_file: field.buffer_path,
                cached_responses: field.response_highlight.cached_responses,
            },
        );
    }
    CardMultilineOutput {
        text_edit,
        changed: edit_buf.into_changed(),
    }
}

pub(super) struct CardBodyCtx<'a> {
    pub root: Option<&'a Path>,
    pub buffer_path: &'a Path,
    pub buffer_rev: u64,
    pub source: &'a str,
    pub index: usize,
    pub block_id: BlockId,
    pub block: &'a RequestBlock,
    pub is_active: bool,
    pub known: Option<&'a BTreeSet<String>>,
    pub known_rev: u64,
    pub variables: Option<&'a Variables>,
    pub response_highlight: ResponseHighlightContext<'a>,
    pub responses_rev: u64,
    pub current_frame: u64,
    pub file_state: &'a mut FileCardState,
    pub caches: &'a mut HashMap<egui::Id, (u64, HighlightCache)>,
    pub cursor_index: &'a mut usize,
    pub pending_focus_block: &'a mut Option<BlockId>,
    pub focus_editor: &'a mut bool,
    pub pending_edits: &'a mut Vec<PendingEdit>,
}

pub(super) fn show_structured_card_body(
    ui: &mut egui::Ui,
    p: &Palette,
    mut ctx: CardBodyCtx<'_>,
    req: &Request,
) {
    show_method_and_url(ui, p, &mut ctx, req);
    ui.add_space(6.0);
    show_headers_table(ui, p, &mut ctx, req);
    ui.add_space(6.0);
    show_request_body(ui, p, &mut ctx, req);
}

fn show_method_and_url(ui: &mut egui::Ui, p: &Palette, ctx: &mut CardBodyCtx<'_>, req: &Request) {
    let CardBodyCtx {
        root,
        buffer_path,
        buffer_rev,
        source,
        index,
        block_id,
        block,
        is_active,
        known,
        known_rev,
        variables,
        response_highlight,
        responses_rev,
        current_frame,
        file_state,
        caches,
        cursor_index,
        pending_focus_block,
        focus_editor,
        pending_edits,
    } = ctx;
    let root = *root;
    let buffer_path = *buffer_path;
    let buffer_rev = *buffer_rev;
    let source = *source;
    let index = *index;
    let block_id = *block_id;
    let is_active = *is_active;
    let known = *known;
    let known_rev = *known_rev;
    let variables = *variables;
    let response_highlight = *response_highlight;
    let responses_rev = *responses_rev;
    let current_frame = *current_frame;
    let cursor_index = &mut **cursor_index;
    let pending_focus_block = &mut **pending_focus_block;
    let focus_editor = &mut **focus_editor;
    let block_byte_start = block.body_bytes.start;

    // 1. Method selector + dedicated URL field.
    let url_error_before = file_state
        .drafts
        .get(&block_id)
        .and_then(|d| d.url.as_deref())
        .and_then(validate_url_draft);
    ui.horizontal(|ui| {
        let mut selected_method = req.method.clone();
        let method_color = theme::method_color(&selected_method, p);
        let combo = egui::ComboBox::from_id_salt(("card_method", root, buffer_path, block_id))
            .width(88.0)
            .selected_text(
                egui::RichText::new(&selected_method)
                    .monospace()
                    .strong()
                    .color(method_color),
            )
            .show_ui(ui, |ui| {
                for &method in STANDARD_METHODS {
                    let color = theme::method_color(method, p);
                    ui.selectable_value(
                        &mut selected_method,
                        method.to_owned(),
                        egui::RichText::new(method)
                            .monospace()
                            .strong()
                            .color(color),
                    );
                }
                if !STANDARD_METHODS
                    .iter()
                    .any(|&m| m.eq_ignore_ascii_case(&req.method))
                {
                    let color = theme::method_color(&req.method, p);
                    ui.selectable_value(
                        &mut selected_method,
                        req.method.clone(),
                        egui::RichText::new(&req.method)
                            .monospace()
                            .strong()
                            .color(color),
                    );
                }
            });
        if combo.response.clicked() || combo.response.has_focus() {
            file_state.set_active_id(Some(block_id));
            *cursor_index = file_state.char_offset_for(buffer_rev, source, block_byte_start);
        }
        if selected_method != req.method {
            file_state.set_active_id(Some(block_id));
            *cursor_index = file_state.char_offset_for(buffer_rev, source, block_byte_start);
            pending_edits.push(PendingEdit::SetMethod {
                index,
                method: selected_method,
            });
        }

        let url_id = egui::Id::new(("card_url", root, buffer_path, block_id));
        let url_focused = ui.ctx().memory(|mem| mem.has_focus(url_id));
        let url_outer_w = ui.available_width().max(120.0);
        let url_cache_entry = caches.entry(url_id).or_default();
        url_cache_entry.0 = current_frame;
        let url_cache = &mut url_cache_entry.1;
        let initial_url = file_state
            .drafts
            .get(&block_id)
            .and_then(|d| d.url.as_deref())
            .unwrap_or(req.url.as_str())
            .to_owned();
        let (url_output, url_changed) = {
            let mut url_buf = EditBuffer::new(&initial_url);
            let output =
                theme::inline_input_frame_state(p, url_focused, url_error_before.is_some())
                    .show(ui, |ui| {
                        editor::show_variable_singleline(
                            ui,
                            &mut url_buf,
                            url_cache,
                            VariableFieldConfig {
                                id: url_id,
                                base_kind: TokenKind::Url,
                                known,
                                known_rev: Some(known_rev),
                                responses: Some(response_highlight),
                                responses_rev: Some(responses_rev),
                                hint_text: "Request URL…",
                                desired_width: (url_outer_w - 16.0).max(104.0),
                                frame: false,
                            },
                        )
                    })
                    .inner;
            (output, url_buf.into_changed())
        };

        if let Some(vars) = variables {
            let current_url = url_changed.as_deref().unwrap_or(&initial_url);
            variable_tooltip::show(
                ui,
                &url_output,
                url_cache,
                current_url,
                VariableTooltip {
                    variables: vars,
                    current_file: buffer_path,
                    cached_responses: response_highlight.cached_responses,
                },
            );
        }

        let url_resp = if let Some(err) = url_error_before {
            url_output
                .response
                .response
                .on_hover_text(format!("{err} · press Esc to revert"))
        } else {
            url_output.response.response
        };

        if url_resp.has_focus() || url_resp.gained_focus() || url_resp.clicked() {
            file_state.set_active_id(Some(block_id));
            *cursor_index = file_state.char_offset_for(buffer_rev, source, block_byte_start);
        }
        if *pending_focus_block == Some(block_id) {
            url_resp.request_focus();
            url_resp.scroll_to_me(Some(egui::Align::Center));
            *pending_focus_block = None;
        } else if *focus_editor && is_active {
            url_resp.request_focus();
            *focus_editor = false;
        }

        let escape_revert = url_error_before.is_some()
            && (url_resp.has_focus() || url_resp.lost_focus())
            && ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if escape_revert {
            if let Some(draft) = file_state.drafts.get_mut(&block_id) {
                draft.url = None;
            }
        } else if let Some(url_text) = url_changed {
            if validate_url_draft(&url_text).is_some() {
                file_state.drafts.entry(block_id).or_default().url = Some(url_text);
            } else {
                let trimmed = url_text.trim();
                if url_text != trimmed {
                    file_state.drafts.entry(block_id).or_default().url = Some(url_text.clone());
                } else if let Some(draft) = file_state.drafts.get_mut(&block_id) {
                    draft.url = None;
                }
                pending_edits.push(PendingEdit::SetUrl {
                    index,
                    url: trimmed.to_owned(),
                });
            }
        }
        if url_resp.lost_focus()
            && let Some(draft) = file_state.drafts.get_mut(&block_id)
            && draft
                .url
                .as_deref()
                .is_some_and(|u| validate_url_draft(u).is_none())
        {
            draft.url = None;
        }
    });
    if let Some(err) = file_state
        .drafts
        .get(&block_id)
        .and_then(|d| d.url.as_deref())
        .and_then(validate_url_draft)
    {
        show_validation_hint(ui, &format!("{err} · Esc to revert"), p.danger);
    }
}

fn show_request_body(ui: &mut egui::Ui, p: &Palette, ctx: &mut CardBodyCtx<'_>, req: &Request) {
    let CardBodyCtx {
        root,
        buffer_path,
        buffer_rev,
        source,
        index,
        block_id,
        block,
        known,
        known_rev,
        variables,
        response_highlight,
        responses_rev,
        current_frame,
        file_state,
        caches,
        cursor_index,
        pending_edits,
        ..
    } = ctx;
    let root = *root;
    let buffer_path = *buffer_path;
    let buffer_rev = *buffer_rev;
    let source = *source;
    let index = *index;
    let block_id = *block_id;
    let block = *block;
    let known = *known;
    let known_rev = *known_rev;
    let variables = *variables;
    let response_highlight = *response_highlight;
    let responses_rev = *responses_rev;
    let current_frame = *current_frame;
    let cursor_index = &mut **cursor_index;
    let block_byte_start = block.body_bytes.start;

    let editable_body = parser::editable_request_body(source, block);
    let has_body = editable_body.is_some();
    let show_body =
        has_body || is_write_method(&req.method) || file_state.is_id_body_shown(block_id);
    let json_content_type = headers_json_content_type(&req.headers);

    if show_body {
        let (initial_body, trimmed_nl) = editable_body.unwrap_or(("", false));
        let trimmed_start = initial_body.trim_start();
        let is_json_badge = json_content_type == Some(true)
            || (json_content_type.is_none()
                && !trimmed_start.starts_with("{{")
                && trimmed_start.starts_with(['{', '[']));

        ui.horizontal(|ui| {
            theme::section(ui, "Body");
            if is_json_badge {
                theme::pill(
                    ui,
                    "JSON",
                    p.accent,
                    p.tint(p.accent, if p.dark { 40 } else { 26 }),
                );
            }
        });
        ui.add_space(2.0);

        let body_out = show_card_multiline_field(
            ui,
            p,
            caches,
            CardMultilineField {
                editor_id: egui::Id::new(("card_body_editor", root, buffer_path, block_id)),
                hscroll_id: egui::Id::new(("card_body_hscroll", root, buffer_path, block_id)),
                syntax: SliceSyntax::Body { json_content_type },
                initial: initial_body,
                first_line_number: 1,
                min_rows: 3,
                hint_text: Some("Request body…"),
                buffer_path,
                known,
                known_rev,
                variables,
                response_highlight,
                responses_rev,
                current_frame,
            },
        );
        let output = body_out.text_edit;

        if file_state
            .drafts
            .get_mut(&block_id)
            .is_some_and(|d| std::mem::take(&mut d.focus_body))
        {
            output.response.request_focus();
        }
        if output.response.has_focus()
            || output.response.gained_focus()
            || output.response.clicked()
        {
            file_state.set_active_id(Some(block_id));
            *cursor_index = file_state.char_offset_for(buffer_rev, source, block_byte_start);
        }

        if let Some(mut body_text) = body_out.changed {
            if body_text.is_empty() {
                file_state.set_id_body_shown(block_id);
            } else if trimmed_nl {
                body_text.push('\n');
            }
            pending_edits.push(PendingEdit::SetBody {
                index,
                new_body: body_text,
            });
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
                    file_state.set_active_id(Some(block_id));
                    *cursor_index =
                        file_state.char_offset_for(buffer_rev, source, block_byte_start);
                    file_state.set_id_body_shown(block_id);
                    file_state.drafts.entry(block_id).or_default().focus_body = true;
                }
            });
        });
    }
}

fn show_headers_table(ui: &mut egui::Ui, p: &Palette, ctx: &mut CardBodyCtx<'_>, req: &Request) {
    let CardBodyCtx {
        root,
        buffer_path,
        buffer_rev,
        source,
        index,
        block_id,
        block,
        known,
        known_rev,
        variables,
        response_highlight,
        responses_rev,
        current_frame,
        file_state,
        caches,
        cursor_index,
        pending_edits,
        ..
    } = ctx;
    let root = *root;
    let buffer_path = *buffer_path;
    let buffer_rev = *buffer_rev;
    let source = *source;
    let index = *index;
    let block_id = *block_id;
    let block_byte_start = block.body_bytes.start;
    let known = *known;
    let known_rev = *known_rev;
    let variables = *variables;
    let response_highlight = *response_highlight;
    let responses_rev = *responses_rev;
    let current_frame = *current_frame;
    let cursor_index = &mut **cursor_index;

    let has_pending_header = file_state
        .drafts
        .get(&block_id)
        .is_some_and(|d| d.pending_header.is_some());

    ui.horizontal(|ui| {
        theme::section(ui, "Headers");
        if !req.headers.is_empty() {
            theme::pill(
                ui,
                req.headers.len().to_string(),
                p.weak,
                p.tint(p.text, if p.dark { 20 } else { 12 }),
            );
        } else if !has_pending_header {
            ui.label(egui::RichText::new("None").small().color(p.weak));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::ghost_action_button(ui, icons::PLUS, "Header", "+ Header", p)
                .on_hover_text("Add an HTTP request header")
                .clicked()
            {
                file_state.set_active_id(Some(block_id));
                *cursor_index = file_state.char_offset_for(buffer_rev, source, block_byte_start);
                let draft = file_state.drafts.entry(block_id).or_default();
                if draft.pending_header.is_none() {
                    draft.pending_header = Some((String::new(), String::new()));
                }
                draft.focus_pending_header = true;
            }
        });
    });

    let has_pending_header = file_state
        .drafts
        .get(&block_id)
        .is_some_and(|d| d.pending_header.is_some());
    if req.headers.is_empty() && !has_pending_header {
        return;
    }

    ui.add_space(2.0);
    let cols = theme::KvTableColumns::compute(
        ui.available_width(),
        ui.spacing().item_spacing.x,
        100.0,
        60.0,
        22.0,
    );
    let mono_font = egui::TextStyle::Monospace.resolve(ui.style());

    theme::card_table_frame(p).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;

        theme::kv_table_header(ui, "NAME", "VALUE", cols, p);

        let row_h = ui.spacing().interact_size.y;
        let row_env = HeaderRowEnv {
            root,
            buffer_path,
            block_id,
            cols,
            row_h,
            mono_font: &mono_font,
            known,
            known_rev,
            variables,
            response_highlight,
            responses_rev,
            current_frame,
            p,
        };

        // Existing header rows.
        for (h_idx, (orig_name, orig_val)) in req.headers.iter().enumerate() {
            theme::hairline(ui, p);
            let name_error_before = file_state
                .drafts
                .get(&block_id)
                .and_then(|d| d.header_names.get(&h_idx))
                .and_then(|n| validate_header_name(n));
            theme::table_row_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (row_out, name_changed, val_changed) = {
                        let initial_name = file_state
                            .drafts
                            .get(&block_id)
                            .and_then(|d| d.header_names.get(&h_idx))
                            .map(String::as_str)
                            .unwrap_or(orig_name.as_str());
                        let initial_val = file_state
                            .drafts
                            .get(&block_id)
                            .and_then(|d| d.header_values.get(&h_idx))
                            .map(String::as_str)
                            .unwrap_or(orig_val.as_str());

                        let mut name_buf = EditBuffer::new(initial_name);
                        let mut val_buf = EditBuffer::new(initial_val);
                        let name_alert = name_error_before
                            .map(|err| (p.danger, format!("{err} · press Esc to revert")));
                        let row_out = row_env.render_row(
                            ui,
                            caches,
                            h_idx,
                            &mut name_buf,
                            &mut val_buf,
                            HeaderRowOpts {
                                name_alert: name_alert.as_ref().map(|(c, tip)| (*c, tip.as_str())),
                                focus_name: false,
                            },
                        );
                        (row_out, name_buf.into_changed(), val_buf.into_changed())
                    };
                    let HeaderRowOutput {
                        name_resp,
                        val_output,
                        remove_clicked,
                    } = row_out;

                    if name_resp.has_focus()
                        || name_resp.clicked()
                        || val_output.response.has_focus()
                        || val_output.response.clicked()
                    {
                        file_state.set_active_id(Some(block_id));
                        *cursor_index =
                            file_state.char_offset_for(buffer_rev, source, block_byte_start);
                    }

                    let escape_revert = name_error_before.is_some()
                        && (name_resp.has_focus() || name_resp.lost_focus())
                        && ui
                            .ctx()
                            .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));

                    if remove_clicked {
                        file_state.set_active_id(Some(block_id));
                        *cursor_index =
                            file_state.char_offset_for(buffer_rev, source, block_byte_start);
                        if let Some(draft) = file_state.drafts.get_mut(&block_id) {
                            draft.remove_header_at(h_idx);
                        }
                        pending_edits.push(PendingEdit::RemoveHeader {
                            index,
                            header_index: h_idx,
                        });
                    } else if escape_revert {
                        if let Some(draft) = file_state.drafts.get_mut(&block_id) {
                            draft.header_names.remove(&h_idx);
                            draft.header_values.remove(&h_idx);
                        }
                    } else if name_changed.is_some() || val_changed.is_some() {
                        let name_buf = name_changed.unwrap_or_else(|| {
                            file_state
                                .drafts
                                .get(&block_id)
                                .and_then(|d| d.header_names.get(&h_idx))
                                .cloned()
                                .unwrap_or_else(|| orig_name.clone())
                        });
                        let val_buf = val_changed.unwrap_or_else(|| {
                            file_state
                                .drafts
                                .get(&block_id)
                                .and_then(|d| d.header_values.get(&h_idx))
                                .cloned()
                                .unwrap_or_else(|| orig_val.clone())
                        });
                        if validate_header_name(&name_buf).is_some() {
                            let draft = file_state.drafts.entry(block_id).or_default();
                            draft.header_names.insert(h_idx, name_buf);
                            if val_buf != *orig_val {
                                draft.header_values.insert(h_idx, val_buf);
                            } else {
                                draft.header_values.remove(&h_idx);
                            }
                        } else {
                            let trimmed_name = name_buf.trim();
                            let draft = file_state.drafts.entry(block_id).or_default();
                            if name_buf != trimmed_name {
                                draft.header_names.insert(h_idx, name_buf.clone());
                            } else {
                                draft.header_names.remove(&h_idx);
                            }
                            let trimmed_val = val_buf.trim();
                            if val_buf != trimmed_val {
                                draft.header_values.insert(h_idx, val_buf.clone());
                            } else {
                                draft.header_values.remove(&h_idx);
                            }
                            pending_edits.push(PendingEdit::SetHeader {
                                index,
                                header_index: h_idx,
                                name: trimmed_name.to_owned(),
                                value: trimmed_val.to_owned(),
                            });
                        }
                    }

                    if name_resp.lost_focus()
                        && let Some(draft) = file_state.drafts.get_mut(&block_id)
                        && draft
                            .header_names
                            .get(&h_idx)
                            .is_some_and(|n| validate_header_name(n).is_none())
                    {
                        draft.header_names.remove(&h_idx);
                    }
                    if val_output.response.lost_focus()
                        && let Some(draft) = file_state.drafts.get_mut(&block_id)
                        && draft
                            .header_names
                            .get(&h_idx)
                            .is_none_or(|n| validate_header_name(n).is_none())
                    {
                        draft.header_values.remove(&h_idx);
                    }
                });
                if let Some(err) = file_state
                    .drafts
                    .get(&block_id)
                    .and_then(|d| d.header_names.get(&h_idx))
                    .and_then(|n| validate_header_name(n))
                {
                    ui.add_space(2.0);
                    show_validation_hint(ui, &format!("{err} · Esc to revert"), p.danger);
                }
            });
        }

        // Pending new header row rendered at slot `req.headers.len()` so committing keeps the
        // exact same egui::Id without losing keyboard focus.
        if let Some((mut p_name, mut p_val)) = file_state
            .drafts
            .get_mut(&block_id)
            .and_then(|d| d.pending_header.take())
        {
            let slot = req.headers.len();
            let focus_now = file_state
                .drafts
                .get_mut(&block_id)
                .is_some_and(|d| std::mem::take(&mut d.focus_pending_header));

            theme::hairline(ui, p);
            let mut keep_pending = true;
            theme::table_row_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    let name_alert = if !p_name.is_empty()
                        && let Some(err) = validate_header_name(&p_name)
                    {
                        Some((p.danger, err))
                    } else if p_name.trim().is_empty() && !p_val.trim().is_empty() {
                        Some((p.warning, "Enter a header name to save this header"))
                    } else {
                        None
                    };

                    let HeaderRowOutput {
                        name_resp,
                        val_output,
                        remove_clicked: cancel_clicked,
                    } = row_env.render_row(
                        ui,
                        caches,
                        slot,
                        &mut p_name,
                        &mut p_val,
                        HeaderRowOpts {
                            name_alert,
                            focus_name: focus_now,
                        },
                    );

                    if name_resp.has_focus()
                        || name_resp.clicked()
                        || val_output.response.has_focus()
                        || val_output.response.clicked()
                    {
                        file_state.set_active_id(Some(block_id));
                        *cursor_index =
                            file_state.char_offset_for(buffer_rev, source, block_byte_start);
                    }

                    if cancel_clicked {
                        keep_pending = false;
                    } else if validate_header_name(&p_name).is_none() {
                        let trimmed_name = p_name.trim();
                        let trimmed_val = p_val.trim();
                        let draft = file_state.drafts.entry(block_id).or_default();
                        if p_name != trimmed_name {
                            draft.header_names.insert(slot, p_name.clone());
                        }
                        if p_val != trimmed_val {
                            draft.header_values.insert(slot, p_val.clone());
                        }
                        pending_edits.push(PendingEdit::AddHeader {
                            index,
                            name: trimmed_name.to_owned(),
                            value: trimmed_val.to_owned(),
                        });
                        keep_pending = false;
                    }
                });
                if keep_pending {
                    let pending_err = if !p_name.is_empty() {
                        validate_header_name(&p_name)
                    } else {
                        None
                    };
                    if let Some(err) = pending_err {
                        ui.add_space(2.0);
                        show_validation_hint(ui, err, p.danger);
                    } else if p_name.trim().is_empty() && !p_val.trim().is_empty() {
                        ui.add_space(2.0);
                        show_validation_hint(
                            ui,
                            "Enter a header name to save this header",
                            p.warning,
                        );
                    }
                }
            });

            if keep_pending {
                file_state
                    .drafts
                    .entry(block_id)
                    .or_default()
                    .pending_header = Some((p_name, p_val));
            }
        }
    });
}

struct HeaderRowEnv<'a> {
    root: Option<&'a Path>,
    buffer_path: &'a Path,
    block_id: BlockId,
    cols: theme::KvTableColumns,
    row_h: f32,
    mono_font: &'a egui::FontId,
    known: Option<&'a BTreeSet<String>>,
    known_rev: u64,
    variables: Option<&'a Variables>,
    response_highlight: ResponseHighlightContext<'a>,
    responses_rev: u64,
    current_frame: u64,
    p: &'a Palette,
}

struct HeaderRowOutput {
    name_resp: egui::Response,
    val_output: egui::text_edit::TextEditOutput,
    remove_clicked: bool,
}

struct HeaderRowOpts<'a> {
    name_alert: Option<(egui::Color32, &'a str)>,
    focus_name: bool,
}

impl HeaderRowEnv<'_> {
    fn render_row<N: egui::TextBuffer, V: egui::TextBuffer>(
        &self,
        ui: &mut egui::Ui,
        caches: &mut HashMap<egui::Id, (u64, HighlightCache)>,
        slot: usize,
        name_buf: &mut N,
        val_buf: &mut V,
        opts: HeaderRowOpts<'_>,
    ) -> HeaderRowOutput {
        let name_id = egui::Id::new((
            "card_hdr_name",
            self.root,
            self.buffer_path,
            self.block_id,
            slot,
        ));
        let val_id = egui::Id::new((
            "card_hdr_val",
            self.root,
            self.buffer_path,
            self.block_id,
            slot,
        ));
        let val_cache_entry = caches.entry(val_id).or_default();
        val_cache_entry.0 = self.current_frame;
        let val_cache = &mut val_cache_entry.1;

        let name_resp = ui.add(
            egui::TextEdit::singleline(name_buf)
                .id(name_id)
                .font(self.mono_font.clone())
                .frame(egui::Frame::NONE)
                .margin(egui::Margin::symmetric(0, 2))
                .hint_text("Header name")
                .desired_width(self.cols.left_width),
        );
        if let Some((color, tip)) = opts.name_alert {
            paint_field_stroke(ui, name_resp.rect, color);
            let _ = name_resp.clone().on_hover_text(tip);
        }
        if opts.focus_name {
            name_resp.request_focus();
        }

        paint_column_divider(ui, self.cols.sep_width, self.row_h, self.p);

        let val_output = editor::show_variable_singleline(
            ui,
            val_buf,
            val_cache,
            VariableFieldConfig {
                id: val_id,
                base_kind: TokenKind::Plain,
                known: self.known,
                known_rev: Some(self.known_rev),
                responses: Some(self.response_highlight),
                responses_rev: Some(self.responses_rev),
                hint_text: "Value",
                desired_width: self.cols.right_width,
                frame: false,
            },
        );
        if let Some(vars) = self.variables {
            variable_tooltip::show(
                ui,
                &val_output,
                val_cache,
                val_buf.as_str(),
                VariableTooltip {
                    variables: vars,
                    current_file: self.buffer_path,
                    cached_responses: self.response_highlight.cached_responses,
                },
            );
        }

        let remove_clicked = theme::danger_icon_button(
            ui,
            icons::X,
            "×",
            egui::vec2(self.cols.action_width, self.row_h),
            self.p,
        )
        .on_hover_text("Remove header")
        .clicked();

        HeaderRowOutput {
            name_resp,
            val_output,
            remove_clicked,
        }
    }
}

fn paint_field_stroke(ui: &egui::Ui, rect: egui::Rect, color: egui::Color32) {
    ui.painter().rect_stroke(
        rect.expand2(egui::vec2(2.0, 0.0)),
        egui::CornerRadius::same(4),
        egui::Stroke::new(1.0, color),
        egui::StrokeKind::Inside,
    );
}

fn paint_column_divider(ui: &mut egui::Ui, sep_w: f32, row_h: f32, p: &Palette) {
    let (sep_rect, _) = ui.allocate_exact_size(egui::vec2(sep_w, row_h), egui::Sense::hover());
    ui.painter().vline(
        sep_rect.center().x,
        sep_rect.y_range(),
        egui::Stroke::new(1.0, p.border),
    );
}

fn show_validation_hint(ui: &mut egui::Ui, message: &str, color: egui::Color32) {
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
    ctx: CardBodyCtx<'_>,
    err: &str,
) {
    let CardBodyCtx {
        root,
        buffer_path,
        buffer_rev,
        source,
        index,
        block_id,
        block,
        is_active,
        known,
        known_rev,
        variables,
        response_highlight,
        responses_rev,
        current_frame,
        file_state,
        caches,
        cursor_index,
        pending_focus_block,
        focus_editor,
        pending_edits,
    } = ctx;

    ui.label(egui::RichText::new(err).small().color(p.danger));
    ui.add_space(4.0);

    let (initial_slice, trimmed_nl) = trim_trailing_block_newline(source, block.body_bytes.clone());
    let field_out = show_card_multiline_field(
        ui,
        p,
        caches,
        CardMultilineField {
            editor_id: egui::Id::new(("card_editor", root, buffer_path, block_id)),
            hscroll_id: egui::Id::new(("card_hscroll", root, buffer_path, block_id)),
            syntax: SliceSyntax::File(SyntaxKind::Http),
            initial: initial_slice,
            first_line_number: block.body_start_line + 1,
            min_rows: 3,
            hint_text: None,
            buffer_path,
            known,
            known_rev,
            variables,
            response_highlight,
            responses_rev,
            current_frame,
        },
    );
    let output = field_out.text_edit;

    if output.response.has_focus() || output.response.gained_focus() || output.response.clicked() {
        file_state.set_active_id(Some(block_id));
        if let Some(range) = output.cursor_range {
            let prefix_chars =
                file_state.char_offset_for(buffer_rev, source, block.body_bytes.start);
            *cursor_index = prefix_chars + range.primary.index.0;
        }
    }

    if *pending_focus_block == Some(block_id) {
        output.response.request_focus();
        output.response.scroll_to_me(Some(egui::Align::Center));
        *pending_focus_block = None;
    } else if *focus_editor && is_active {
        output.response.request_focus();
        *focus_editor = false;
    }

    if let Some(mut edit_text) = field_out.changed {
        if trimmed_nl {
            edit_text.push('\n');
        }
        pending_edits.push(PendingEdit::BlockRaw {
            index,
            new_body: edit_text,
        });
    }
}
