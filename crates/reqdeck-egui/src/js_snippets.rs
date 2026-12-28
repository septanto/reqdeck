//! Editor header `Snippets` menu, dynamic `# @name` hook stubs, and searchable
//! Quick API Reference popover for `<file>.http.js` files.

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
    show_snippets_popover(
        ui,
        SnippetsPopoverConfig {
            popup_id: snippets_popup_id(),
            button_label: "Snippets",
            button_hover: "Insert a ReqDeck script snippet at the cursor",
            named_section_title: "Add hook for # @name",
        },
        p,
        || {
            let named_items = catalog::unhooked_request_ids(source, paired_request_ids)
                .into_iter()
                .map(|id| NamedSnippetItem {
                    label: format!("request(\"{id}\")"),
                    badge: "stub",
                    hover: format!("Insert per-request hook stub for `# @name {id}`"),
                    template: catalog::request_hook_template(&id),
                    top_level: true,
                })
                .collect();

            let groups = SnippetCategory::ALL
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

/// Render the searchable `API` reference popover button in the `.http.js` editor header.
pub fn show_api_reference_button(
    ui: &mut egui::Ui,
    filter: &mut String,
    p: &Palette,
) -> Option<SnippetInsertion> {
    show_reference_popover(
        ui,
        filter,
        ReferencePopoverConfig {
            popup_id: api_ref_popup_id(),
            button_label: "API",
            button_hover: "ReqDeck JS scripting API reference · click an entry to insert",
            filter_hint: "Filter API (req, res, expect, vars, crypto…)",
            empty_message: "No matching API entries",
        },
        p,
        |ui, query, any_shown, chosen| {
            for receiver in ApiReceiver::ALL {
                let receiver_matches =
                    !query.is_empty() && contains_ascii_case_insensitive(receiver.label(), query);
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
                if *any_shown {
                    theme::dropdown_divider(ui, p);
                }
                *any_shown = true;
                theme::dropdown_section(ui, receiver.label(), p);
                for doc in matching {
                    if reference_row(ui, doc.signature, doc.summary, doc.return_type, p).clicked() {
                        let top_level = doc.receiver == ApiReceiver::Global
                            && matches!(
                                doc.name,
                                "beforeEach" | "afterEach" | "onError" | "request"
                            );
                        *chosen = Some(SnippetInsertion {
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
                if *any_shown {
                    theme::dropdown_divider(ui, p);
                }
                *any_shown = true;
                theme::dropdown_section(ui, "Directives", p);
                for dir in matching_dirs {
                    if reference_row(ui, dir.signature, dir.summary, Some(dir.range), p).clicked() {
                        *chosen = Some(SnippetInsertion {
                            template: dir.insert_template.to_owned(),
                            top_level: true,
                            label: dir.signature.to_owned(),
                        });
                        ui.close();
                    }
                }
            }
        },
    )
}
