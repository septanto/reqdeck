use super::{
    FileCardState, PendingEdit,
    structured::{CardMultilineField, show_card_multiline_field, trim_trailing_block_newline},
};
use crate::{
    editor::{HighlightCache, SliceSyntax},
    icons,
    theme::{self, Palette},
};
use eframe::egui;
use posterman_core::{
    editor::SyntaxKind, env::Variables, highlight::ResponseHighlightContext, parser::Preamble,
};
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
};

pub(super) struct PreambleParams<'a> {
    pub root: Option<&'a Path>,
    pub buffer_path: &'a Path,
    pub source: &'a str,
    pub preamble: &'a Preamble,
    pub known: Option<&'a BTreeSet<String>>,
    pub known_rev: u64,
    pub variables: Option<&'a Variables>,
    pub response_highlight: ResponseHighlightContext<'a>,
    pub responses_rev: u64,
    pub current_frame: u64,
    pub file_state: &'a mut FileCardState,
    pub caches: &'a mut HashMap<egui::Id, (u64, HighlightCache)>,
    pub cursor_index: &'a mut usize,
    pub pending_edits: &'a mut Vec<PendingEdit>,
}

pub(super) fn show_preamble_card(ui: &mut egui::Ui, p: &Palette, params: PreambleParams<'_>) {
    let PreambleParams {
        root,
        buffer_path,
        source,
        preamble,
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
    } = params;

    let preamble_bg_idx = ui.painter().add(egui::Shape::Noop);
    let preamble_scope = ui.scope_builder(
        egui::UiBuilder::new()
            .id_salt(("preamble_card", root, buffer_path))
            .sense(egui::Sense::hover()),
        |ui| {
            theme::preamble_container_frame().show(ui, |ui| {
                let header_bg_idx = ui.painter().add(egui::Shape::Noop);
                let header_scope = ui.scope_builder(
                    egui::UiBuilder::new()
                        .id_salt(("preamble_header", root, buffer_path))
                        .sense(egui::Sense::click()),
                    |ui| {
                        ui.set_min_width(ui.available_width().max(1.0));
                        ui.horizontal(|ui| {
                            let chevron = if file_state.preamble_expanded {
                                icons::CHEVRON_DOWN
                            } else {
                                icons::CHEVRON_RIGHT
                            };
                            ui.add(
                                egui::Label::new(
                                    icons::rich(ui.ctx(), chevron).size(12.0).color(p.weak),
                                )
                                .selectable(false),
                            );
                            let var_color = if preamble.variable_names.is_empty() {
                                p.weak
                            } else {
                                p.accent
                            };
                            ui.add(
                                egui::Label::new(
                                    icons::rich(ui.ctx(), icons::VARIABLE)
                                        .size(13.0)
                                        .color(var_color),
                                )
                                .selectable(false),
                            );
                            let title = if preamble.variable_names.is_empty() {
                                "File header"
                            } else {
                                "File variables"
                            };
                            ui.add(
                                egui::Label::new(egui::RichText::new(title).strong().color(p.text))
                                    .selectable(false),
                            );
                            if !preamble.variable_names.is_empty() {
                                let count = preamble.variable_names.len();
                                let badge = if count == 1 {
                                    "1 var".to_owned()
                                } else {
                                    format!("{count} vars")
                                };
                                theme::pill(
                                    ui,
                                    badge,
                                    p.accent,
                                    p.tint(p.accent, if p.dark { 40 } else { 28 }),
                                );
                                let preview = preamble
                                    .variable_names
                                    .iter()
                                    .map(|name| format!("@{name}"))
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&preview)
                                            .monospace()
                                            .small()
                                            .color(p.weak),
                                    )
                                    .selectable(false)
                                    .truncate(),
                                )
                                .on_hover_text(&preview);
                            }
                            let remaining = ui.available_width().max(0.0);
                            if remaining > 0.0 {
                                ui.allocate_space(egui::vec2(
                                    remaining,
                                    ui.spacing().interact_size.y,
                                ));
                            }
                        });
                    },
                );
                let header_resp = header_scope.response;
                let header_rect = header_resp.rect.expand2(egui::vec2(4.0, 2.0));
                if header_resp.hovered() {
                    ui.painter().set(
                        header_bg_idx,
                        egui::Shape::rect_filled(
                            header_rect,
                            egui::CornerRadius::same(6),
                            p.tint(p.text, if p.dark { 10 } else { 7 }),
                        ),
                    );
                }
                theme::paint_focus_ring(
                    ui.painter(),
                    header_rect,
                    egui::CornerRadius::same(6),
                    &header_resp,
                    p,
                );
                if header_resp.clicked() {
                    file_state.preamble_expanded = !file_state.preamble_expanded;
                }

                if file_state.preamble_expanded {
                    ui.add_space(3.0);
                    theme::hairline(ui, p);
                    ui.add_space(4.0);
                    let (initial_slice, trimmed_nl) =
                        trim_trailing_block_newline(source, preamble.bytes.clone());
                    let field_out = show_card_multiline_field(
                        ui,
                        p,
                        caches,
                        CardMultilineField {
                            editor_id: egui::Id::new(("preamble_editor", root, buffer_path)),
                            hscroll_id: egui::Id::new(("preamble_hscroll", root, buffer_path)),
                            syntax: SliceSyntax::File(SyntaxKind::Http),
                            initial: initial_slice,
                            first_line_number: 1,
                            min_rows: 2,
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
                    if (output.response.has_focus()
                        || output.response.gained_focus()
                        || output.response.clicked())
                        && let Some(range) = output.cursor_range
                    {
                        *cursor_index = range.primary.index.0;
                    }
                    if let Some(mut edit_text) = field_out.changed {
                        if trimmed_nl {
                            edit_text.push('\n');
                        }
                        pending_edits.push(PendingEdit::Preamble {
                            new_preamble: edit_text,
                        });
                    }
                }
            });
        },
    );
    let preamble_resp = preamble_scope.response;
    theme::paint_preamble_surface(
        ui.painter(),
        preamble_bg_idx,
        preamble_resp.rect,
        preamble_resp.hovered(),
        p,
    );
    ui.add_space(5.0);
}
