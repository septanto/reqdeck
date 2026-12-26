//! Editor header `Snippets` menu, dynamic `# @name` response-chaining stubs, and
//! searchable Quick `Syntax` Reference popover for `.http` files in Raw mode.

use crate::{
    editor_snippets::{SnippetInsertion, reference_row},
    icons,
    theme::{self, Palette},
};
use eframe::egui;
use reqdeck_core::{
    http_lang::catalog::{self, HttpRefSection, HttpSnippetCategory},
    json_tree::contains_ascii_case_insensitive,
    parser::Document,
};

fn snippets_popup_id() -> egui::Id {
    egui::Id::unique("reqdeck_http_snippets_popup")
}

fn syntax_ref_popup_id() -> egui::Id {
    egui::Id::unique("reqdeck_http_syntax_ref_popup")
}

/// Render the `Snippets` dropdown button in the `.http` Raw editor header.
pub fn show_snippets_button(
    ui: &mut egui::Ui,
    doc: Option<&Document>,
    p: &Palette,
) -> Option<SnippetInsertion> {
    let popup_id = snippets_popup_id();
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let btn = theme::labeled_icon_button(ui, icons::PLUS, "Snippets", open, true, p)
        .on_hover_text("Insert an HTTP request, header, or directive snippet at the cursor");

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
                    let named_ids = doc.map(catalog::named_request_ids).unwrap_or_default();
                    if !named_ids.is_empty() {
                        theme::dropdown_section(ui, "Chain from # @name", p);
                        for id in &named_ids {
                            let label = format!("{{{{{id}.response.body.…}}}}");
                            let resp = theme::dropdown_item(
                                ui,
                                icons::SEND,
                                &label,
                                Some("ref"),
                                true,
                                Some(p.accent),
                                p,
                            )
                            .on_hover_text(format!(
                                "Insert response body reference for `# @name {id}`"
                            ));
                            if resp.clicked() {
                                chosen = Some(SnippetInsertion {
                                    template: catalog::response_ref_template(id),
                                    top_level: false,
                                    label,
                                });
                                ui.close();
                            }
                        }
                        theme::dropdown_divider(ui, p);
                    }

                    for (cat_idx, category) in HttpSnippetCategory::ALL.iter().enumerate() {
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

/// Render the searchable `Syntax` quick-reference popover button in the `.http` Raw editor header.
pub fn show_syntax_reference_button(
    ui: &mut egui::Ui,
    filter: &mut String,
    p: &Palette,
) -> Option<SnippetInsertion> {
    let popup_id = syntax_ref_popup_id();
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let btn = theme::labeled_icon_button(ui, icons::CODE, "Syntax", open, true, p)
        .on_hover_text("ReqDeck .http syntax reference · click an entry to insert");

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
                    .hint_text("Filter syntax (GET, Header, @var, @name, multipart…)")
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(2.0);
            let query = filter.trim();
            let mut any_shown = false;

            egui::ScrollArea::vertical()
                .max_height(360.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for section in HttpRefSection::ALL {
                        let section_matches = !query.is_empty()
                            && contains_ascii_case_insensitive(section.label(), query);

                        if section == HttpRefSection::Headers {
                            let matching: Vec<_> = catalog::all_headers()
                                .iter()
                                .filter(|hdr| {
                                    query.is_empty()
                                        || section_matches
                                        || contains_ascii_case_insensitive(hdr.name, query)
                                        || contains_ascii_case_insensitive(hdr.summary, query)
                                        || contains_ascii_case_insensitive(hdr.example, query)
                                })
                                .collect();
                            if matching.is_empty() {
                                continue;
                            }
                            if any_shown {
                                theme::dropdown_divider(ui, p);
                            }
                            any_shown = true;
                            theme::dropdown_section(ui, section.label(), p);
                            for hdr in matching {
                                if reference_row(ui, hdr.name, hdr.summary, Some(hdr.example), p)
                                    .clicked()
                                {
                                    let default_val = hdr
                                        .values
                                        .first()
                                        .map(|(v, _)| *v)
                                        .or_else(|| {
                                            hdr.example.split_once(':').map(|(_, v)| v.trim())
                                        })
                                        .unwrap_or("value");
                                    chosen = Some(SnippetInsertion {
                                        template: format!("{}: ${{0:{default_val}}}", hdr.name),
                                        top_level: false,
                                        label: hdr.name.to_owned(),
                                    });
                                    ui.close();
                                }
                            }
                            continue;
                        }

                        let matching: Vec<_> = catalog::all_syntax_docs()
                            .iter()
                            .filter(|doc| {
                                doc.section == section
                                    && (query.is_empty()
                                        || section_matches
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
                        theme::dropdown_section(ui, section.label(), p);
                        for doc in matching {
                            if reference_row(ui, doc.signature, doc.summary, doc.note, p).clicked()
                            {
                                chosen = Some(SnippetInsertion {
                                    template: doc.insert_template.to_owned(),
                                    top_level: doc.top_level,
                                    label: doc.signature.to_owned(),
                                });
                                ui.close();
                            }
                        }
                    }

                    if !any_shown {
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new("No matching syntax entries")
                                .small()
                                .color(p.weak),
                        );
                    }
                });
        });
    chosen
}
