//! Editor header `Snippets` menu, dynamic `# @name` hook stubs, and searchable
//! Quick API Reference popover for `<file>.http.js` files.

use crate::{
    editor_snippets::{SnippetInsertion, reference_row},
    icons,
    theme::{self, Palette},
};
use eframe::egui;
use reqdeck_core::{
    contains_ascii_case_insensitive,
    script::catalog::{self, ApiReceiver, SnippetCategory},
};

fn snippets_popup_id() -> egui::Id {
    egui::Id::unique("reqdeck_js_snippets_popup")
}

fn api_ref_popup_id() -> egui::Id {
    egui::Id::unique("reqdeck_js_api_ref_popup")
}

/// Render the `Snippets` dropdown button in the `.http.js` editor header.
pub fn show_snippets_button(
    ui: &mut egui::Ui,
    source: &str,
    paired_request_ids: &[String],
    p: &Palette,
) -> Option<SnippetInsertion> {
    let popup_id = snippets_popup_id();
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let btn = theme::labeled_icon_button(ui, icons::PLUS, "Snippets", open, true, p)
        .on_hover_text("Insert a ReqDeck script snippet at the cursor");

    let mut chosen = None;
    egui::Popup::menu(&btn)
        .id(popup_id)
        .align(egui::RectAlign::BOTTOM_START)
        .gap(6.0)
        .width(280.0)
        .frame(theme::dropdown_frame(p))
        .show(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 2.0);
            egui::ScrollArea::vertical()
                .max_height(380.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let unhooked = catalog::unhooked_request_ids(source, paired_request_ids);
                    if !unhooked.is_empty() {
                        theme::dropdown_section(ui, "Add hook for # @name", p);
                        for id in &unhooked {
                            let label = format!("request(\"{id}\")");
                            let resp = theme::dropdown_item(
                                ui,
                                icons::SEND,
                                &label,
                                Some("stub"),
                                true,
                                Some(p.accent),
                                p,
                            )
                            .on_hover_text(format!(
                                "Insert per-request hook stub for `# @name {id}`"
                            ));
                            if resp.clicked() {
                                chosen = Some(SnippetInsertion {
                                    template: catalog::request_hook_template(id),
                                    top_level: true,
                                    label,
                                });
                                ui.close();
                            }
                        }
                        theme::dropdown_divider(ui, p);
                    }

                    for (cat_idx, category) in SnippetCategory::ALL.iter().enumerate() {
                        if cat_idx > 0 {
                            theme::dropdown_divider(ui, p);
                        }
                        theme::dropdown_section(ui, category.label(), p);
                        for snippet in catalog::all_snippets()
                            .iter()
                            .filter(|s| s.category == *category)
                        {
                            let preview = catalog::expand_snippet(snippet.body, "", "\n").text;
                            let resp = theme::dropdown_item(
                                ui,
                                icons::CODE,
                                snippet.label,
                                None,
                                true,
                                None,
                                p,
                            )
                            .on_hover_ui(|ui| {
                                ui.set_max_width(340.0);
                                ui.label(
                                    egui::RichText::new(snippet.description)
                                        .small()
                                        .color(p.weak),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(&preview)
                                        .monospace()
                                        .small()
                                        .color(p.text),
                                );
                            });
                            if resp.clicked() {
                                chosen = Some(SnippetInsertion {
                                    template: snippet.body.to_owned(),
                                    top_level: snippet.top_level,
                                    label: snippet.label.to_owned(),
                                });
                                ui.close();
                            }
                        }
                    }
                });
        });
    chosen
}

/// Render the searchable `API` reference popover button in the `.http.js` editor header.
pub fn show_api_reference_button(
    ui: &mut egui::Ui,
    filter: &mut String,
    p: &Palette,
) -> Option<SnippetInsertion> {
    let popup_id = api_ref_popup_id();
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let btn = theme::labeled_icon_button(ui, icons::CODE, "API", open, true, p)
        .on_hover_text("ReqDeck JS scripting API reference · click an entry to insert");

    let mut chosen = None;
    egui::Popup::menu(&btn)
        .id(popup_id)
        .align(egui::RectAlign::BOTTOM_START)
        .gap(6.0)
        .width(360.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .frame(theme::dropdown_frame(p))
        .show(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
            ui.add(
                egui::TextEdit::singleline(filter)
                    .hint_text("Filter API (req, res, expect, vars, crypto…)")
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(2.0);
            let query = filter.trim();
            let mut any_shown = false;

            egui::ScrollArea::vertical()
                .max_height(360.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for receiver in ApiReceiver::ALL {
                        let receiver_matches = !query.is_empty()
                            && contains_ascii_case_insensitive(receiver.label(), query);
                        let matching: Vec<_> = catalog::all_api_docs()
                            .iter()
                            .filter(|doc| {
                                doc.receiver == receiver
                                    && (query.is_empty()
                                        || receiver_matches
                                        || contains_ascii_case_insensitive(doc.name, query)
                                        || contains_ascii_case_insensitive(doc.signature, query)
                                        || contains_ascii_case_insensitive(doc.summary, query))
                            })
                            .collect();
                        if matching.is_empty() {
                            continue;
                        }
                        if any_shown {
                            theme::dropdown_divider(ui, p);
                        }
                        any_shown = true;
                        theme::dropdown_section(ui, receiver.label(), p);
                        for doc in matching {
                            if reference_row(ui, doc.signature, doc.summary, doc.return_type, p)
                                .clicked()
                            {
                                let top_level = doc.receiver == ApiReceiver::Global
                                    && matches!(
                                        doc.name,
                                        "beforeEach" | "afterEach" | "onError" | "request"
                                    );
                                chosen = Some(SnippetInsertion {
                                    template: doc.insert_template.to_owned(),
                                    top_level,
                                    label: doc.signature.to_owned(),
                                });
                                ui.close();
                            }
                        }
                    }

                    let dir_section_matches =
                        !query.is_empty() && contains_ascii_case_insensitive("Directives", query);
                    let matching_dirs: Vec<_> = catalog::all_directives()
                        .iter()
                        .filter(|dir| {
                            query.is_empty()
                                || dir_section_matches
                                || contains_ascii_case_insensitive(dir.name, query)
                                || contains_ascii_case_insensitive(dir.signature, query)
                                || contains_ascii_case_insensitive(dir.summary, query)
                        })
                        .collect();
                    if !matching_dirs.is_empty() {
                        if any_shown {
                            theme::dropdown_divider(ui, p);
                        }
                        any_shown = true;
                        theme::dropdown_section(ui, "Directives", p);
                        for dir in matching_dirs {
                            if reference_row(ui, dir.signature, dir.summary, Some(dir.range), p)
                                .clicked()
                            {
                                chosen = Some(SnippetInsertion {
                                    template: dir.insert_template.to_owned(),
                                    top_level: true,
                                    label: dir.signature.to_owned(),
                                });
                                ui.close();
                            }
                        }
                    }

                    if !any_shown {
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new("No matching API entries")
                                .small()
                                .color(p.weak),
                        );
                    }
                });
        });
    chosen
}
