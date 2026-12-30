//! Editor header `Insert` menu, dynamic `# @name` hook stubs, and searchable
//! Quick API Reference popover for `<file>.http.js` files.

use crate::{
    editor_snippets::{
        InsertMenuConfig, NamedSnippetItem, ReferencePopoverConfig, SnippetCategoryGroup,
        SnippetInsertion, SnippetMenuEntry, reference_row, show_insert_menu,
    },
    theme::{self, Palette},
};
use eframe::egui;
use reqdeck_core::{
    contains_ascii_case_insensitive,
    script::{
        catalog::{self, ApiReceiver, SnippetCategory},
        hooks::HookSlot,
    },
};

fn snippets_popup_id() -> egui::Id {
    egui::Id::unique("reqdeck_js_snippets_popup")
}

fn api_ref_popup_id() -> egui::Id {
    egui::Id::unique("reqdeck_js_api_ref_popup")
}

/// Render the `Insert` menu of the `.http.js` editor header, including the searchable API
/// reference it opens.
pub fn show_insert_button(
    ui: &mut egui::Ui,
    source: &str,
    paired_request_ids: &[String],
    filter: &mut String,
    p: &Palette,
) -> Option<SnippetInsertion> {
    show_insert_menu(
        ui,
        InsertMenuConfig {
            popup_id: snippets_popup_id(),
            button_hover: "Insert a ReqDeck script snippet at the cursor",
            named_section_title: "Add hook for # @name",
            reference: ReferencePopoverConfig {
                popup_id: api_ref_popup_id(),
                menu_label: "API reference…",
                menu_hover: "Search the script API",
                filter_hint: "Filter API (req, res, expect, vars, crypto…)",
                empty_message: "No matching API entries",
            },
        },
        filter,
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
                            disabled: None,
                        })
                        .collect(),
                })
                .collect();

            (named_items, groups)
        },
        |ui, query, any_shown, chosen| {
            show_api_reference(ui, query, any_shown, chosen, None, p);
        },
    )
}

/// `Insert` menu of one request hook, whose `params` are the names it can use. Leaves out what
/// belongs outside a hook. `id` is unique to the hook's editor.
pub fn show_hook_insert_button(
    ui: &mut egui::Ui,
    id: egui::Id,
    slot: HookSlot,
    params: &[String],
    filter: &mut String,
    p: &Palette,
) -> Option<SnippetInsertion> {
    show_insert_menu(
        ui,
        InsertMenuConfig {
            popup_id: id.with("snippets"),
            button_hover: "Insert a script snippet at the cursor",
            named_section_title: "",
            reference: ReferencePopoverConfig {
                popup_id: id.with("api_reference"),
                menu_label: "API reference…",
                menu_hover: "Search the script API",
                filter_hint: "Filter API (req, res, expect, vars, crypto…)",
                empty_message: "No matching API entries",
            },
        },
        filter,
        p,
        || {
            let entries = |category: SnippetCategory| -> Vec<_> {
                catalog::all_snippets()
                    .iter()
                    .filter(|s| s.category == category && s.slots.contains(&slot))
                    .map(|s| SnippetMenuEntry {
                        label: s.label,
                        description: s.description,
                        template: s.body,
                        top_level: false,
                        disabled: s.missing_param(params).map(|name| {
                            format!(
                                "Needs `{name}`. Add it to {}(…) in the script file.",
                                slot.key()
                            )
                        }),
                    })
                    .collect()
            };
            // The most common first. The other categories are top-level only.
            let categories = match slot {
                HookSlot::Before => vec![
                    SnippetCategory::HeadersAndQuery,
                    SnippetCategory::AuthAndCrypto,
                    SnippetCategory::Variables,
                ],
                HookSlot::After => vec![SnippetCategory::Assertions, SnippetCategory::Variables],
            };
            let groups = categories
                .into_iter()
                .map(|category| SnippetCategoryGroup {
                    label: category.label(),
                    items: entries(category),
                })
                .collect();
            (Vec::new(), groups)
        },
        |ui, query, any_shown, chosen| {
            show_api_reference(ui, query, any_shown, chosen, Some((slot, params)), p);
        },
    )
}

/// Sections of the searchable API reference. For a hook, `hook` limits it to what works inside
/// that hook slot and parameter list.
fn show_api_reference(
    ui: &mut egui::Ui,
    query: &str,
    any_shown: &mut bool,
    chosen: &mut Option<SnippetInsertion>,
    hook: Option<(HookSlot, &[String])>,
    p: &Palette,
) {
    let is_top_level = |doc: &catalog::ApiDoc| {
        doc.receiver == ApiReceiver::Global
            && matches!(doc.name, "beforeEach" | "afterEach" | "onError" | "request")
    };
    let is_before_only_req = |doc: &catalog::ApiDoc| {
        doc.receiver == ApiReceiver::Req
            && matches!(
                doc.name,
                "setHeader"
                    | "addHeader"
                    | "removeHeader"
                    | "setQuery"
                    | "removeQuery"
                    | "setBody"
                    | "setJson"
                    | "abort"
            )
    };
    let has_param =
        |name: &str| hook.is_none_or(|(_, params)| params.iter().any(|param| param == name));
    for receiver in ApiReceiver::ALL {
        let in_scope = match receiver {
            ApiReceiver::Req => has_param("req"),
            ApiReceiver::Res => {
                hook.is_none_or(|(slot, _)| slot == HookSlot::After) && has_param("res")
            }
            ApiReceiver::Ctx => has_param("ctx"),
            _ => true,
        };
        if !in_scope {
            continue;
        }
        let receiver_matches =
            !query.is_empty() && contains_ascii_case_insensitive(receiver.label(), query);
        let matching: Vec<_> = catalog::all_api_docs()
            .iter()
            .filter(|doc| {
                doc.receiver == receiver
                    && !(hook.is_some() && is_top_level(doc))
                    && !(hook.is_some_and(|(slot, _)| slot == HookSlot::After)
                        && is_before_only_req(doc))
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
                let top_level = is_top_level(doc);
                *chosen = Some(SnippetInsertion {
                    template: doc.insert_template.to_owned(),
                    top_level,
                    label: doc.signature.to_owned(),
                });
                ui.close();
            }
        }
    }

    if hook.is_some() {
        // Directives only work at the top of the script file.
        return;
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
}
