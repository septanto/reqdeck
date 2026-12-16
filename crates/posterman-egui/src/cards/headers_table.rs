use super::{
    BlockId, CardBlockView, CardFrameState, CardRenderEnv, PendingEdit,
    structured::{paint_field_stroke, show_validation_hint, validate_header_name},
};
use crate::{
    editor::{self, EditBuffer, HighlightCache, VariableFieldConfig},
    icons,
    theme::{self, Palette},
    variable_tooltip::{self, VariableTooltip},
};
use eframe::egui;
use posterman_core::{highlight::TokenKind, parser::Request};
use std::collections::HashMap;

pub(super) fn show_headers_table(
    ui: &mut egui::Ui,
    p: &Palette,
    env: CardRenderEnv<'_>,
    state: &mut CardFrameState<'_>,
    card: CardBlockView<'_>,
    req: &Request,
) {
    let block_id = card.block_id;
    let block_byte_start = card.block.body_bytes.start;
    let has_pending_header = state
        .file_state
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
            if theme::ghost_action_button(ui, icons::PLUS, "Header", "+ Header", p)
                .on_hover_text("Add an HTTP request header")
                .clicked()
            {
                state.activate_block(env, block_id, block_byte_start);
                let draft = state.file_state.drafts.entry(block_id).or_default();
                if draft.pending_header.is_none() {
                    draft.pending_header = Some((String::new(), String::new()));
                }
                draft.focus_pending_header = true;
            }
        });
    });

    let has_pending_header = state
        .file_state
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

        let row_env = HeaderRowEnv {
            env,
            block_id,
            cols,
            row_h: ui.spacing().interact_size.y,
            mono_font: &mono_font,
            p,
        };

        for (h_idx, (orig_name, orig_val)) in req.headers.iter().enumerate() {
            show_existing_header_row(
                ui,
                &row_env,
                state,
                block_byte_start,
                h_idx,
                orig_name,
                orig_val,
            );
        }

        show_pending_header_row(ui, &row_env, state, block_byte_start, req.headers.len());
    });
}

fn show_existing_header_row(
    ui: &mut egui::Ui,
    row_env: &HeaderRowEnv<'_>,
    state: &mut CardFrameState<'_>,
    block_byte_start: usize,
    h_idx: usize,
    orig_name: &str,
    orig_val: &str,
) {
    let p = row_env.p;
    let block_id = row_env.block_id;
    theme::hairline(ui, p);

    let name_error_before = state
        .file_state
        .drafts
        .get(&block_id)
        .and_then(|d| d.header_names.get(&h_idx))
        .and_then(|n| validate_header_name(n));

    theme::table_row_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            let (row_out, name_changed, val_changed) = {
                let initial_name = state
                    .file_state
                    .drafts
                    .get(&block_id)
                    .and_then(|d| d.header_names.get(&h_idx))
                    .map(String::as_str)
                    .unwrap_or(orig_name);
                let initial_val = state
                    .file_state
                    .drafts
                    .get(&block_id)
                    .and_then(|d| d.header_values.get(&h_idx))
                    .map(String::as_str)
                    .unwrap_or(orig_val);

                let mut name_buf = EditBuffer::new(initial_name);
                let mut val_buf = EditBuffer::new(initial_val);
                let name_alert =
                    name_error_before.map(|err| (p.danger, format!("{err} · press Esc to revert")));
                let row_out = row_env.render_row(
                    ui,
                    state.caches,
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

            if name_resp.gained_focus()
                || name_resp.clicked()
                || val_output.response.gained_focus()
                || val_output.response.clicked()
            {
                state.activate_block(row_env.env, block_id, block_byte_start);
            }

            let escape_revert = name_error_before.is_some()
                && (name_resp.has_focus() || name_resp.lost_focus())
                && ui
                    .ctx()
                    .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));

            if remove_clicked {
                state.activate_block(row_env.env, block_id, block_byte_start);
                if let Some(draft) = state.file_state.drafts.get_mut(&block_id) {
                    draft.remove_header_at(h_idx);
                }
                state.pending_edits.push(PendingEdit::RemoveHeader {
                    block_id,
                    header_index: h_idx,
                });
            } else if escape_revert {
                if let Some(draft) = state.file_state.drafts.get_mut(&block_id) {
                    draft.header_names.remove(&h_idx);
                    draft.header_values.remove(&h_idx);
                }
            } else if name_changed.is_some() || val_changed.is_some() {
                let name_buf = name_changed.unwrap_or_else(|| {
                    state
                        .file_state
                        .drafts
                        .get(&block_id)
                        .and_then(|d| d.header_names.get(&h_idx))
                        .cloned()
                        .unwrap_or_else(|| orig_name.to_owned())
                });
                let val_buf = val_changed.unwrap_or_else(|| {
                    state
                        .file_state
                        .drafts
                        .get(&block_id)
                        .and_then(|d| d.header_values.get(&h_idx))
                        .cloned()
                        .unwrap_or_else(|| orig_val.to_owned())
                });
                if validate_header_name(&name_buf).is_some() {
                    let draft = state.file_state.drafts.entry(block_id).or_default();
                    draft.header_names.insert(h_idx, name_buf);
                    if val_buf != orig_val {
                        draft.header_values.insert(h_idx, val_buf);
                    } else {
                        draft.header_values.remove(&h_idx);
                    }
                } else {
                    let trimmed_name = name_buf.trim();
                    let draft = state.file_state.drafts.entry(block_id).or_default();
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
                    state.pending_edits.push(PendingEdit::SetHeader {
                        block_id,
                        header_index: h_idx,
                        name: trimmed_name.to_owned(),
                        value: trimmed_val.to_owned(),
                    });
                }
            }

            if name_resp.lost_focus()
                && let Some(draft) = state.file_state.drafts.get_mut(&block_id)
                && draft
                    .header_names
                    .get(&h_idx)
                    .is_some_and(|n| validate_header_name(n).is_none())
            {
                draft.header_names.remove(&h_idx);
            }
            if val_output.response.lost_focus()
                && let Some(draft) = state.file_state.drafts.get_mut(&block_id)
                && draft
                    .header_names
                    .get(&h_idx)
                    .is_none_or(|n| validate_header_name(n).is_none())
            {
                draft.header_values.remove(&h_idx);
            }
        });
        if let Some(err) = state
            .file_state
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

/// Pending new header row rendered at slot `req.headers.len()` so committing keeps the
/// exact same `egui::Id` without losing keyboard focus.
fn show_pending_header_row(
    ui: &mut egui::Ui,
    row_env: &HeaderRowEnv<'_>,
    state: &mut CardFrameState<'_>,
    block_byte_start: usize,
    slot: usize,
) {
    let p = row_env.p;
    let block_id = row_env.block_id;
    let Some((mut p_name, mut p_val)) = state
        .file_state
        .drafts
        .get_mut(&block_id)
        .and_then(|d| d.pending_header.take())
    else {
        return;
    };
    let focus_now = state
        .file_state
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
                state.caches,
                slot,
                &mut p_name,
                &mut p_val,
                HeaderRowOpts {
                    name_alert,
                    focus_name: focus_now,
                },
            );

            if name_resp.gained_focus()
                || name_resp.clicked()
                || val_output.response.gained_focus()
                || val_output.response.clicked()
            {
                state.activate_block(row_env.env, block_id, block_byte_start);
            }

            if cancel_clicked {
                keep_pending = false;
            } else if validate_header_name(&p_name).is_none() {
                let trimmed_name = p_name.trim();
                let trimmed_val = p_val.trim();
                let draft = state.file_state.drafts.entry(block_id).or_default();
                if p_name != trimmed_name {
                    draft.header_names.insert(slot, p_name.clone());
                }
                if p_val != trimmed_val {
                    draft.header_values.insert(slot, p_val.clone());
                }
                state.pending_edits.push(PendingEdit::AddHeader {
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
                show_validation_hint(ui, "Enter a header name to save this header", p.warning);
            }
        }
    });

    if keep_pending {
        state
            .file_state
            .drafts
            .entry(block_id)
            .or_default()
            .pending_header = Some((p_name, p_val));
    }
}

struct HeaderRowEnv<'a> {
    env: CardRenderEnv<'a>,
    block_id: BlockId,
    cols: theme::KvTableColumns,
    row_h: f32,
    mono_font: &'a egui::FontId,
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
        let name_id = egui::Id::unique((
            "card_hdr_name",
            self.env.root,
            self.env.buffer_path,
            self.block_id,
            slot,
        ));
        let val_id = egui::Id::unique((
            "card_hdr_val",
            self.env.root,
            self.env.buffer_path,
            self.block_id,
            slot,
        ));
        let val_cache_entry = caches.entry(val_id).or_default();
        val_cache_entry.0 = self.env.current_frame;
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

        let val_output = editor::show_variable_singleline(
            ui,
            val_buf,
            val_cache,
            VariableFieldConfig {
                id: val_id,
                base_kind: TokenKind::Plain,
                known: self.env.known,
                known_rev: Some(self.env.known_rev),
                responses: Some(self.env.response_highlight),
                responses_rev: Some(self.env.responses_rev),
                hint_text: "Value",
                desired_width: self.cols.right_width,
                frame: false,
            },
        );
        if let Some(vars) = self.env.variables {
            variable_tooltip::show(
                ui,
                &val_output,
                val_cache,
                val_buf.as_str(),
                VariableTooltip {
                    variables: vars,
                    file_source: self.env.source,
                    current_file: self.env.buffer_path,
                    cached_responses: self.env.response_highlight.cached_responses,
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
