//! Shared snippet insertion planning and reference-row rendering used by both
//! `js_snippets` and `http_snippets`.

use crate::theme::Palette;
use eframe::egui;
use reqdeck_core::code_editor::snippet::expand_snippet;
#[cfg(test)]
use reqdeck_core::editor::EditorBuffer;

/// Pending snippet or reference template chosen from an editor header popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetInsertion {
    pub template: String,
    pub top_level: bool,
    pub label: String,
}

/// Pure edit plan for inserting a snippet into an `EditorBuffer`.
pub struct SnippetEditPlan {
    pub range: std::ops::Range<usize>,
    pub replacement: String,
    pub selection: reqdeck_core::code_editor::Selection,
    pub start_char: usize,
    #[cfg(test)]
    pub select_end: Option<usize>,
}

/// Render a clickable entry row inside a searchable quick-reference popover (`API` or `Syntax`).
pub fn reference_row(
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

    let expanded = expand_snippet(&insertion.template, indent, line_ending);
    let prefix_chars = prefix.chars().count();
    let insert_start_char = text[..byte_pos].chars().count();
    let replacement = format!("{prefix}{}{suffix}", expanded.text);

    let rel_start_byte = reqdeck_core::code_editor::char_index_to_byte(
        &replacement,
        prefix_chars + expanded.cursor_char_offset,
    );
    let sel_start_byte = byte_pos + rel_start_byte;
    let selection = if expanded.select_char_len > 0 {
        let rel_end_byte = reqdeck_core::code_editor::char_index_to_byte(
            &replacement,
            prefix_chars + expanded.cursor_char_offset + expanded.select_char_len,
        );
        reqdeck_core::code_editor::Selection::new(sel_start_byte, byte_pos + rel_end_byte)
    } else {
        reqdeck_core::code_editor::Selection::collapsed(sel_start_byte)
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
