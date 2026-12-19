//! Editor header `Snippets` menu, dynamic `# @name` hook stubs, and searchable
//! Quick API Reference popover for `<file>.http.js` files.

use crate::{
    icons,
    theme::{self, Palette},
};
use eframe::egui;
#[cfg(test)]
use posterman_core::editor::EditorBuffer;
use posterman_core::{
    json_tree::contains_ascii_case_insensitive,
    script::catalog::{self, ApiReceiver, SnippetCategory},
};

/// Pending snippet or API template chosen from the editor header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetInsertion {
    pub template: String,
    pub top_level: bool,
    pub label: String,
}

fn snippets_popup_id() -> egui::Id {
    egui::Id::unique("posterman_js_snippets_popup")
}

fn api_ref_popup_id() -> egui::Id {
    egui::Id::unique("posterman_js_api_ref_popup")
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
        .on_hover_text("Insert a Posterman script snippet at the cursor");

    let mut chosen = None;
    egui::Popup::menu(&btn)
        .id(popup_id)
        .align(egui::RectAlign::BOTTOM_END)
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
        .on_hover_text("Posterman JS scripting API reference · click an entry to insert");

    let mut chosen = None;
    egui::Popup::menu(&btn)
        .id(popup_id)
        .align(egui::RectAlign::BOTTOM_END)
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
                            if api_ref_row(ui, doc.signature, doc.summary, doc.return_type, p)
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
                            if api_ref_row(ui, dir.signature, dir.summary, Some(dir.range), p)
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

fn api_ref_row(
    ui: &mut egui::Ui,
    signature: &str,
    summary: &str,
    detail: Option<&str>,
    p: &Palette,
) -> egui::Response {
    let response = ui
        .allocate_ui_with_layout(
            egui::vec2(ui.available_width(), 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                let frame = egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(8, 5))
                    .corner_radius(6);
                let prepared = frame.show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(signature)
                                    .monospace()
                                    .small()
                                    .strong()
                                    .color(p.accent),
                            )
                            .selectable(false),
                        );
                        if let Some(detail) = detail {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(detail)
                                        .monospace()
                                        .small()
                                        .color(p.weak),
                                )
                                .selectable(false),
                            );
                        }
                    });
                    ui.add(
                        egui::Label::new(egui::RichText::new(summary).small().color(p.text))
                            .selectable(false),
                    );
                });
                let click = ui.interact(
                    prepared.response.rect,
                    ui.make_persistent_id(signature),
                    egui::Sense::click(),
                );
                if click.hovered() {
                    ui.painter().rect_filled(
                        prepared.response.rect,
                        6.0,
                        p.tint(p.accent, if p.dark { 22 } else { 16 }),
                    );
                }
                let accessible = format!("Insert {signature}");
                click.widget_info(move || {
                    egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &accessible)
                });
                click
            },
        )
        .inner;
    response.on_hover_text("Click to insert at cursor")
}

/// Pure edit plan for inserting a JS snippet into an [`EditorBuffer`].
pub struct SnippetEditPlan {
    pub range: std::ops::Range<usize>,
    pub replacement: String,
    pub selection: posterman_core::code_editor::Selection,
    pub start_char: usize,
    #[cfg(test)]
    pub select_end: Option<usize>,
}

/// Compute the byte range, replacement text, and resulting UTF-8 selection for `insertion`.
pub fn plan_snippet_insertion(
    text: &str,
    cursor_char: usize,
    insertion: &SnippetInsertion,
) -> SnippetEditPlan {
    // `EditorBuffer` normalizes line endings to `\n` internally and restores the file's
    // original LF/CRLF endings losslessly on save.
    let line_ending = "\n";
    let byte_pos = char_to_byte_clamped(text, cursor_char);
    let line_start = text[..byte_pos].rfind('\n').map_or(0, |idx| idx + 1);
    let indent = if insertion.top_level {
        ""
    } else {
        let leading: &str = &text[line_start..byte_pos];
        let indent_bytes = leading
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
        &leading[..indent_bytes]
    };

    let mut prefix = String::new();
    let mut suffix = String::new();
    if insertion.top_level {
        let before = &text[..byte_pos];
        if !before.is_empty() && !before.ends_with("\n\n") && !before.ends_with("\r\n\r\n") {
            if before.ends_with('\n') {
                prefix.push_str(line_ending);
            } else {
                prefix.push_str(line_ending);
                prefix.push_str(line_ending);
            }
        }
        let after = &text[byte_pos..];
        if after.is_empty() || (!after.starts_with('\n') && !after.starts_with("\r\n")) {
            suffix.push_str(line_ending);
        }
    }

    let expanded = catalog::expand_snippet(&insertion.template, indent, line_ending);
    let prefix_chars = prefix.chars().count();
    let insert_start_char = text[..byte_pos].chars().count();
    let replacement = format!("{prefix}{}{suffix}", expanded.text);

    let rel_start_byte = posterman_core::code_editor::char_index_to_byte(
        &replacement,
        prefix_chars + expanded.cursor_char_offset,
    );
    let sel_start_byte = byte_pos + rel_start_byte;
    let selection = if expanded.select_char_len > 0 {
        let rel_end_byte = posterman_core::code_editor::char_index_to_byte(
            &replacement,
            prefix_chars + expanded.cursor_char_offset + expanded.select_char_len,
        );
        posterman_core::code_editor::Selection::new(sel_start_byte, byte_pos + rel_end_byte)
    } else {
        posterman_core::code_editor::Selection::collapsed(sel_start_byte)
    };

    let start_char = insert_start_char + prefix_chars + expanded.cursor_char_offset;
    #[cfg(test)]
    let select_end =
        (expanded.select_char_len > 0).then_some(start_char + expanded.select_char_len);

    SnippetEditPlan {
        range: byte_pos..byte_pos,
        replacement,
        selection,
        start_char,
        #[cfg(test)]
        select_end,
    }
}

/// Insert `insertion` into `buffer` at `cursor_char`, preserving line endings and indentation.
///
/// Returns `(cursor_start_char, optional_selection_end_char)`.
#[cfg(test)]
pub fn apply_snippet_insertion(
    buffer: &mut EditorBuffer,
    cursor_char: usize,
    insertion: &SnippetInsertion,
) -> (usize, Option<usize>) {
    let plan = plan_snippet_insertion(buffer.text(), cursor_char, insertion);
    buffer.replace_byte_range(plan.range, &plan.replacement);
    (plan.start_char, plan.select_end)
}

fn char_to_byte_clamped(text: &str, char_index: usize) -> usize {
    if char_index == 0 {
        return 0;
    }
    text.char_indices()
        .nth(char_index)
        .map_or(text.len(), |(byte, _)| byte)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn apply_snippet_insertion_preserves_crlf_on_save_and_selects_placeholder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("users.http.js"),
            "beforeEach((req) => {\r\n  \r\n});\r\n",
        )
        .unwrap();
        let mut buf = EditorBuffer::load(dir.path(), Path::new("users.http.js")).unwrap();
        // Cursor after the two spaces on line 2 (`EditorBuffer` stores normalized `\n`).
        let cursor = "beforeEach((req) => {\n  ".chars().count();
        let (start, end) = apply_snippet_insertion(
            &mut buf,
            cursor,
            &SnippetInsertion {
                template: "req.setHeader(\"${0:X-Id}\", crypto.uuid());".into(),
                top_level: false,
                label: "X-Id".into(),
            },
        );
        assert!(buf.is_dirty());
        assert!(
            buf.text()
                .contains("  req.setHeader(\"X-Id\", crypto.uuid());\n")
        );
        let end = end.expect("placeholder should be selected");
        let selected: String = buf.text().chars().skip(start).take(end - start).collect();
        assert_eq!(selected, "X-Id");

        buf.save(dir.path()).unwrap();
        let saved = std::fs::read_to_string(dir.path().join("users.http.js")).unwrap();
        assert!(saved.contains("  req.setHeader(\"X-Id\", crypto.uuid());\r\n"));
    }

    #[test]
    fn apply_top_level_snippet_adds_clean_blank_line_separation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("users.http.js"), "beforeEach(() => {});\n").unwrap();
        let mut buf = EditorBuffer::load(dir.path(), Path::new("users.http.js")).unwrap();
        let end_cursor = buf.text().chars().count();
        let _ = apply_snippet_insertion(
            &mut buf,
            end_cursor,
            &SnippetInsertion {
                template: "afterEach((res) => {\n  $0\n});".into(),
                top_level: true,
                label: "afterEach".into(),
            },
        );
        assert_eq!(
            buf.text(),
            "beforeEach(() => {});\n\nafterEach((res) => {\n  \n});\n"
        );
    }

    #[test]
    fn apply_snippet_handles_empty_file_utf8_cursor_and_mid_line_insertion() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("empty.http.js"), "").unwrap();
        let mut empty = EditorBuffer::load(dir.path(), Path::new("empty.http.js")).unwrap();
        let (start, end) = apply_snippet_insertion(
            &mut empty,
            0,
            &SnippetInsertion {
                template: "// @timeout ${0:1500}".into(),
                top_level: true,
                label: "timeout".into(),
            },
        );
        assert_eq!(empty.text(), "// @timeout 1500\n");
        let sel: String = empty
            .text()
            .chars()
            .skip(start)
            .take(end.unwrap() - start)
            .collect();
        assert_eq!(sel, "1500");

        std::fs::write(dir.path().join("utf8.http.js"), "// 🚀 café\nconst x = ;\n").unwrap();
        let mut utf8 = EditorBuffer::load(dir.path(), Path::new("utf8.http.js")).unwrap();
        let cursor = "// 🚀 café\nconst x = ".chars().count();
        let (start, end) = apply_snippet_insertion(
            &mut utf8,
            cursor,
            &SnippetInsertion {
                template: "vars.get(\"${0:token}\")".into(),
                top_level: false,
                label: "vars.get".into(),
            },
        );
        assert_eq!(utf8.text(), "// 🚀 café\nconst x = vars.get(\"token\");\n");
        let sel: String = utf8
            .text()
            .chars()
            .skip(start)
            .take(end.unwrap() - start)
            .collect();
        assert_eq!(sel, "token");
    }
}
