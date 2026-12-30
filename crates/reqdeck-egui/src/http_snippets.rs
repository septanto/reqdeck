//! Editor header `Insert` menu, dynamic `# @name` response references, and
//! searchable Quick `Syntax` Reference popover for `.http` files in Raw mode.

use crate::{
    editor_snippets::{
        InsertMenuConfig, ReferencePopoverConfig, SnippetCategoryGroup, SnippetInsertion,
        SnippetMenuEntry, reference_row, show_insert_menu,
    },
    theme::{self, Palette},
};
use eframe::egui;
use reqdeck_core::{
    contains_ascii_case_insensitive,
    http_lang::catalog::{self, HttpRefSection},
    parser::Document,
};

fn snippets_popup_id() -> egui::Id {
    egui::Id::unique("reqdeck_http_snippets_popup")
}

fn syntax_ref_popup_id() -> egui::Id {
    egui::Id::unique("reqdeck_http_syntax_ref_popup")
}

/// Snippets offered directly in the `Insert` menu, by catalog trigger. The full set is
/// searchable in the syntax reference.
const MENU_REQUESTS: [(&str, &str); 5] = [
    ("get", "GET"),
    ("postJson", "POST with JSON"),
    ("postForm", "POST with form"),
    ("multipart", "File upload"),
    ("graphql", "GraphQL"),
];
const MENU_HEADERS: [(&str, &str); 2] = [("bearer", "Bearer token"), ("basicAuth", "Basic auth")];

fn menu_group(
    label: &'static str,
    entries: &[(&str, &'static str)],
) -> SnippetCategoryGroup<'static> {
    SnippetCategoryGroup {
        label,
        items: entries
            .iter()
            .filter_map(|(trigger, label)| {
                let snippet = catalog::all_snippets()
                    .iter()
                    .find(|s| s.trigger == *trigger)?;
                Some(SnippetMenuEntry {
                    label,
                    description: snippet.description,
                    template: snippet.body,
                    top_level: snippet.top_level,
                    disabled: None,
                })
            })
            .collect(),
    }
}

/// Render the `Insert` menu of the `.http` Raw editor header, including the searchable syntax
/// reference it opens.
pub fn show_insert_button(
    ui: &mut egui::Ui,
    doc: Option<&Document>,
    filter: &mut String,
    p: &Palette,
) -> Option<SnippetInsertion> {
    show_insert_menu(
        ui,
        InsertMenuConfig {
            popup_id: snippets_popup_id(),
            button_hover: "Insert a request or header at the cursor",
            named_section_title: "",
            reference: ReferencePopoverConfig {
                popup_id: syntax_ref_popup_id(),
                menu_label: "Syntax reference…",
                menu_hover: "Search every snippet, header, and directive",
                filter_hint: "Filter syntax (GET, Header, @var, @name, multipart…)",
                empty_message: "No matching syntax entries",
            },
        },
        filter,
        p,
        || {
            (
                Vec::new(),
                vec![
                    menu_group("Requests", &MENU_REQUESTS),
                    menu_group("Headers", &MENU_HEADERS),
                ],
            )
        },
        |ui, query, any_shown, chosen| {
            show_response_ref_section(ui, doc, query, any_shown, chosen, p);
            show_snippet_section(ui, query, any_shown, chosen, p);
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

/// References to responses of `# @name` requests in the open file.
fn show_response_ref_section(
    ui: &mut egui::Ui,
    doc: Option<&Document>,
    query: &str,
    any_shown: &mut bool,
    chosen: &mut Option<SnippetInsertion>,
    p: &Palette,
) {
    let title = "Chain from # @name";
    let ids: Vec<String> = doc
        .map(catalog::named_request_ids)
        .unwrap_or_default()
        .into_iter()
        .filter(|id| {
            query.is_empty()
                || contains_ascii_case_insensitive(title, query)
                || contains_ascii_case_insensitive(id, query)
        })
        .collect();
    if ids.is_empty() {
        return;
    }
    *any_shown = true;
    theme::dropdown_section(ui, title, p);
    for id in ids {
        let label = format!("{{{{{id}.response.body.…}}}}");
        let summary = format!("Response body of `# @name {id}`");
        if reference_row(ui, &label, &summary, None, p).clicked() {
            *chosen = Some(SnippetInsertion {
                template: catalog::response_ref_template(&id),
                top_level: false,
                label,
            });
            ui.close();
        }
    }
}

fn show_snippet_section(
    ui: &mut egui::Ui,
    query: &str,
    any_shown: &mut bool,
    chosen: &mut Option<SnippetInsertion>,
    p: &Palette,
) {
    let title = "Snippets";
    let matching: Vec<_> = catalog::all_snippets()
        .iter()
        .filter(|s| {
            query.is_empty()
                || contains_ascii_case_insensitive(title, query)
                || contains_ascii_case_insensitive(s.label, query)
                || contains_ascii_case_insensitive(s.description, query)
        })
        .collect();
    if matching.is_empty() {
        return;
    }
    if *any_shown {
        theme::dropdown_divider(ui, p);
    }
    *any_shown = true;
    theme::dropdown_section(ui, title, p);
    for snippet in matching {
        if reference_row(ui, snippet.label, snippet.description, None, p).clicked() {
            *chosen = Some(SnippetInsertion {
                template: snippet.body.to_owned(),
                top_level: snippet.top_level,
                label: snippet.label.to_owned(),
            });
            ui.close();
        }
    }
}
