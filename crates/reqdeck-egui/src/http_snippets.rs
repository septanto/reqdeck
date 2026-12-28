//! Editor header `Snippets` menu, dynamic `# @name` response-chaining stubs, and
//! searchable Quick `Syntax` Reference popover for `.http` files in Raw mode.

use crate::{
    editor_snippets::{
        NamedSnippetItem, ReferencePopoverConfig, SnippetCategoryGroup, SnippetInsertion,
        SnippetMenuEntry, SnippetsPopoverConfig, reference_row, show_reference_popover,
        show_snippets_popover,
    },
    theme::{self, Palette},
};
use eframe::egui;
use reqdeck_core::{
    contains_ascii_case_insensitive,
    http_lang::catalog::{self, HttpRefSection, HttpSnippetCategory},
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
    show_snippets_popover(
        ui,
        SnippetsPopoverConfig {
            popup_id: snippets_popup_id(),
            button_label: "Insert",
            button_hover: "Insert an HTTP request, header, or directive snippet at the cursor",
            named_section_title: "Chain from # @name",
        },
        p,
        || {
            let named_items = doc
                .map(catalog::named_request_ids)
                .unwrap_or_default()
                .into_iter()
                .map(|id| NamedSnippetItem {
                    label: format!("{{{{{id}.response.body.…}}}}"),
                    badge: "ref",
                    hover: format!("Insert response body reference for `# @name {id}`"),
                    template: catalog::response_ref_template(&id),
                    top_level: false,
                })
                .collect();

            let groups = HttpSnippetCategory::ALL
                .iter()
                .map(|category| SnippetCategoryGroup {
                    label: category.label(),
                    items: catalog::all_snippets()
                        .iter()
                        .filter(|s| s.category == *category)
                        .map(|s| SnippetMenuEntry {
                            label: s.label,
                            description: s.description,
                            template: s.body,
                            top_level: s.top_level,
                        })
                        .collect(),
                })
                .collect();

            (named_items, groups)
        },
    )
}

/// Render the searchable `Syntax` quick-reference popover button in the `.http` Raw editor header.
pub fn show_syntax_reference_button(
    ui: &mut egui::Ui,
    filter: &mut String,
    p: &Palette,
) -> Option<SnippetInsertion> {
    show_reference_popover(
        ui,
        filter,
        ReferencePopoverConfig {
            popup_id: syntax_ref_popup_id(),
            button_label: "Syntax",
            button_hover: "ReqDeck .http syntax reference · click an entry to insert",
            filter_hint: "Filter syntax (GET, Header, @var, @name, multipart…)",
            empty_message: "No matching syntax entries",
        },
        p,
        |ui, query, any_shown, chosen| {
            for section in HttpRefSection::ALL {
                let section_matches =
                    !query.is_empty() && contains_ascii_case_insensitive(section.label(), query);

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
                    if *any_shown {
                        theme::dropdown_divider(ui, p);
                    }
                    *any_shown = true;
                    theme::dropdown_section(ui, section.label(), p);
                    for hdr in matching {
                        if reference_row(ui, hdr.name, hdr.summary, Some(hdr.example), p).clicked()
                        {
                            let default_val = hdr
                                .values
                                .first()
                                .map(|(v, _)| *v)
                                .or_else(|| hdr.example.split_once(':').map(|(_, v)| v.trim()))
                                .unwrap_or("value");
                            *chosen = Some(SnippetInsertion {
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
                if *any_shown {
                    theme::dropdown_divider(ui, p);
                }
                *any_shown = true;
                theme::dropdown_section(ui, section.label(), p);
                for doc in matching {
                    if reference_row(ui, doc.signature, doc.summary, doc.note, p).clicked() {
                        *chosen = Some(SnippetInsertion {
                            template: doc.insert_template.to_owned(),
                            top_level: doc.top_level,
                            label: doc.signature.to_owned(),
                        });
                        ui.close();
                    }
                }
            }
        },
    )
}
