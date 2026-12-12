use super::{
    BlockId, PendingEdit,
    structured::{CardBodyCtx, paint_field_stroke, show_validation_hint, validate_header_name},
};
use crate::{
    editor::{self, EditBuffer, HighlightCache, VariableFieldConfig},
    icons,
    theme::{self, Palette},
    variable_tooltip::{self, LazyVariables, VariableTooltip},
};
use eframe::egui;
use posterman_core::{
    auth::{AuthConfig, AuthScheme},
    highlight::{ResponseHighlightContext, TokenKind},
    parser::Request,
};
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
};

pub(super) fn show_headers_table(
    ui: &mut egui::Ui,
    p: &Palette,
    ctx: &mut CardBodyCtx<'_>,
    req: &Request,
    managed_auth_header: Option<usize>,
    show_add_auth: bool,
) {
    let CardBodyCtx {
        root,
        buffer_path,
        buffer_rev,
        source,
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
                p.subtle_pill_bg(),
            );
        } else if !has_pending_header {
            ui.label(egui::RichText::new("None").small().color(p.weak));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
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
            if show_add_auth
                && theme::ghost_action_button(ui, icons::KEY_ROUND, "Auth", "+ Auth", p)
                    .on_hover_text("Configure Bearer, Basic, or API Key authentication")
                    .clicked()
            {
                file_state.set_active_id(Some(block_id));
                *cursor_index = file_state.char_offset_for(buffer_rev, source, block_byte_start);
                pending_edits.push(PendingEdit::ApplyAuth {
                    block_id,
                    previous: None,
                    next: Some(AuthConfig::default_for(AuthScheme::Bearer)),
                });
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
            file_source: source,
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
                                is_auth_managed: managed_auth_header == Some(h_idx),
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
                            block_id,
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
                                block_id,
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
                            is_auth_managed: false,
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
                            block_id,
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
    file_source: &'a str,
    block_id: BlockId,
    cols: theme::KvTableColumns,
    row_h: f32,
    mono_font: &'a egui::FontId,
    known: Option<&'a BTreeSet<String>>,
    known_rev: u64,
    variables: Option<&'a LazyVariables>,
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
    is_auth_managed: bool,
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
        let name_id = egui::Id::unique((
            "card_hdr_name",
            self.root,
            self.buffer_path,
            self.block_id,
            slot,
        ));
        let val_id = egui::Id::unique((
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
            ui.ctx().accesskit_node_builder(name_id, |node| {
                node.set_label("Header name");
            });
            let _ = name_resp.clone().on_hover_text(tip);
        }
        if opts.focus_name {
            name_resp.request_focus();
        }

        paint_column_divider(ui, self.cols.sep_width, self.row_h, self.p);

        let auth_tag_w = if opts.is_auth_managed { 18.0 } else { 0.0 };
        let val_w = (self.cols.right_width - auth_tag_w).max(40.0);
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
                desired_width: val_w,
                frame: false,
            },
        );
        if opts.is_auth_managed {
            ui.label(
                icons::rich(ui.ctx(), icons::KEY_ROUND)
                    .size(11.5)
                    .color(self.p.accent),
            )
            .on_hover_text("Managed by the Auth helper above");
        }
        if let Some(vars) = self.variables {
            variable_tooltip::show(
                ui,
                &val_output,
                val_cache,
                val_buf.as_str(),
                VariableTooltip {
                    variables: vars,
                    file_source: self.file_source,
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

fn paint_column_divider(ui: &mut egui::Ui, sep_w: f32, row_h: f32, p: &Palette) {
    let (sep_rect, _) = ui.allocate_exact_size(egui::vec2(sep_w, row_h), egui::Sense::hover());
    ui.painter().vline(
        sep_rect.center().x,
        sep_rect.y_range(),
        egui::Stroke::new(1.0, p.border),
    );
}
