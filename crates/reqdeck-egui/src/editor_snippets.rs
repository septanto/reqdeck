//! Shared snippet insertion planning (re-exported from `reqdeck-core`),
//! snippet/quick-reference popovers, and hover doc tooltip rendering used by
//! both `http_snippets`/`js_snippets` and `doc_tooltip`.

use crate::theme::{self, ButtonTone, Palette, Tip as _};
use eframe::egui;
pub use reqdeck_core::code_editor::snippet::{SnippetInsertion, plan_snippet_insertion};

/// A dynamic `# @name`-derived entry shown at the top of an Insert menu.
pub struct NamedSnippetItem {
    pub label: String,
    pub badge: &'static str,
    pub hover: String,
    pub template: String,
    pub top_level: bool,
}

/// A single static snippet entry inside a categorized Insert menu.
pub struct SnippetMenuEntry<'a> {
    pub label: &'a str,
    pub description: &'a str,
    pub template: &'a str,
    pub top_level: bool,
    /// Why the snippet can't be used here. `None` when it can.
    pub disabled: Option<String>,
}

/// A named category of static snippets inside an Insert menu.
pub struct SnippetCategoryGroup<'a> {
    pub label: &'a str,
    pub items: Vec<SnippetMenuEntry<'a>>,
}

/// Configuration for [`show_insert_menu`].
pub struct InsertMenuConfig<'a> {
    pub popup_id: egui::Id,
    pub button_hover: &'a str,
    pub named_section_title: &'a str,
    pub reference: ReferencePopoverConfig<'a>,
}

/// Render the `Insert` header button: a menu of snippets with an entry at the bottom that opens
/// a searchable reference popover in its place. `build_items` is only invoked while the menu is
/// open, and `render_sections` while the reference is open.
pub fn show_insert_menu<'a>(
    ui: &mut egui::Ui,
    config: InsertMenuConfig<'_>,
    filter: &mut String,
    p: &Palette,
    build_items: impl FnOnce() -> (Vec<NamedSnippetItem>, Vec<SnippetCategoryGroup<'a>>),
    render_sections: impl FnOnce(&mut egui::Ui, &str, &mut bool, &mut Option<SnippetInsertion>),
) -> Option<SnippetInsertion> {
    let reference = config.reference;
    let reference_open = egui::Popup::is_id_open(ui.ctx(), reference.popup_id);
    let open = reference_open || egui::Popup::is_id_open(ui.ctx(), config.popup_id);
    let btn = theme::text_button(ui, "Insert", ButtonTone::Ghost, open, true, p)
        .tip(config.button_hover, None);

    let mut chosen = None;
    let mut open_reference = false;
    egui::Popup::menu(&btn)
        // A click while the reference is open only dismisses it.
        .open_memory((btn.clicked() && !reference_open).then_some(egui::SetOpenCommand::Toggle))
        .id(config.popup_id)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(6.0)
        .width(280.0)
        .frame(theme::dropdown_frame(p))
        .show(|ui| {
            let (named_items, groups) = build_items();
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
            egui::ScrollArea::vertical()
                .max_height(420.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if !named_items.is_empty() {
                        theme::dropdown_section(ui, config.named_section_title, p);
                        for item in named_items {
                            let resp =
                                theme::dropdown_item(ui, &item.label, Some(item.badge), true, p)
                                    .tip(item.hover, None);
                            if resp.clicked() {
                                chosen = Some(SnippetInsertion {
                                    template: item.template,
                                    top_level: item.top_level,
                                    label: item.label,
                                });
                                ui.close();
                            }
                        }
                        theme::dropdown_divider(ui, p);
                    }

                    for (cat_idx, group) in groups.into_iter().enumerate() {
                        if cat_idx > 0 {
                            theme::dropdown_divider(ui, p);
                        }
                        theme::dropdown_section(ui, group.label, p);
                        for snippet in group.items {
                            let enabled = snippet.disabled.is_none();
                            let resp = theme::dropdown_item(ui, snippet.label, None, enabled, p);
                            let resp = match snippet.disabled {
                                Some(reason) => resp.tip(reason, None),
                                None => resp.on_hover_ui(|ui| {
                                    snippet_preview(ui, snippet.description, snippet.template, p)
                                }),
                            };
                            if resp.clicked() {
                                chosen = Some(SnippetInsertion {
                                    template: snippet.template.to_owned(),
                                    top_level: snippet.top_level,
                                    label: snippet.label.to_owned(),
                                });
                                ui.close();
                            }
                        }
                    }
                });
            theme::dropdown_divider(ui, p);
            if theme::dropdown_item(ui, reference.menu_label, None, true, p)
                .tip(reference.menu_hover, None)
                .clicked()
            {
                open_reference = true;
                ui.close();
            }
        });
    if open_reference {
        egui::Popup::open_id(ui.ctx(), reference.popup_id);
        ui.ctx().request_repaint();
    }
    show_reference_popover(&btn, filter, reference, p, render_sections).or(chosen)
}

/// Hover preview of the text a snippet inserts.
fn snippet_preview(ui: &mut egui::Ui, description: &str, template: &str, p: &Palette) {
    let preview = reqdeck_core::code_editor::expand_snippet(template, "", "\n").text;
    ui.set_max_width(340.0);
    ui.label(egui::RichText::new(description).small().color(p.weak));
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(&preview)
            .monospace()
            .small()
            .color(p.text),
    );
}

/// Configuration for the searchable reference opened from [`show_insert_menu`].
pub struct ReferencePopoverConfig<'a> {
    pub popup_id: egui::Id,
    pub menu_label: &'a str,
    pub menu_hover: &'a str,
    pub filter_hint: &'a str,
    pub empty_message: &'a str,
}

/// Render a searchable quick-reference popover below `anchor` and let `render_sections` populate
/// matching sections.
fn show_reference_popover(
    anchor: &egui::Response,
    filter: &mut String,
    config: ReferencePopoverConfig<'_>,
    p: &Palette,
    render_sections: impl FnOnce(&mut egui::Ui, &str, &mut bool, &mut Option<SnippetInsertion>),
) -> Option<SnippetInsertion> {
    let mut chosen = None;
    egui::Popup::menu(anchor)
        .open_memory(None)
        .id(config.popup_id)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(6.0)
        .width(360.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .frame(theme::dropdown_frame(p))
        .show(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
            ui.add(
                egui::TextEdit::singleline(filter)
                    .hint_text(config.filter_hint)
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(2.0);
            let query = filter.trim();
            let mut any_shown = false;

            egui::ScrollArea::vertical()
                .max_height(360.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    render_sections(ui, query, &mut any_shown, &mut chosen);
                    if !any_shown {
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(config.empty_message)
                                .small()
                                .color(p.weak),
                        );
                    }
                });
        });
    chosen
}

/// Render a titled section of quick-reference entries inside a reference popover, inserting a
/// divider when a prior section was already shown and salting row IDs by `(title, signature)`.
pub fn show_reference_section<T>(
    ui: &mut egui::Ui,
    title: &str,
    items: &[T],
    any_shown: &mut bool,
    chosen: &mut Option<SnippetInsertion>,
    p: &Palette,
    mut describe: impl FnMut(&T) -> (&str, &str, Option<&str>, SnippetInsertion),
) {
    if items.is_empty() {
        return;
    }
    if *any_shown {
        theme::dropdown_divider(ui, p);
    }
    *any_shown = true;
    theme::dropdown_section(ui, title, p);
    for item in items {
        let (signature, summary, detail, insertion) = describe(item);
        if reference_row(ui, title, signature, summary, detail, p).clicked() {
            *chosen = Some(insertion);
            ui.close();
        }
    }
}

/// Render a clickable entry row inside a searchable quick-reference popover (`API` or `Syntax`).
pub fn reference_row(
    ui: &mut egui::Ui,
    section: &str,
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
                    ui.make_persistent_id((section, signature)),
                    egui::Sense::click(),
                );
                if click.hovered() {
                    ui.painter().rect_filled(
                        prepared.response.rect,
                        6.0,
                        p.tint(p.accent, if p.dark { 22 } else { 16 }),
                    );
                }
                click.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Button,
                        ui.is_enabled(),
                        format!("Insert {signature}"),
                    )
                });
                click
            },
        )
        .inner;
    response.tip("Click to insert at cursor", None)
}

/// Content fields for a syntax/API hover documentation tooltip card.
pub struct DocTooltipCard<'a> {
    pub title: &'a str,
    pub return_type: Option<&'a str>,
    pub summary: &'a str,
    pub footer: Option<&'a str>,
    pub footer_monospace: bool,
}

/// Render a standardized hover documentation tooltip card at the pointer.
pub fn show_doc_tooltip(response: &egui::Response, card: DocTooltipCard<'_>) {
    let _ = response.clone().on_hover_ui_at_pointer(|ui| {
        ui.set_max_width(360.0);
        let p = Palette::of(ui.ctx());
        if let Some(ret) = card.return_type {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(egui::RichText::new(card.title).monospace().color(p.text));
                ui.label(
                    egui::RichText::new(format!("-> {ret}"))
                        .monospace()
                        .small()
                        .color(p.weak),
                );
            });
        } else {
            ui.label(egui::RichText::new(card.title).monospace().color(p.text));
        }
        ui.add_space(3.0);
        ui.label(egui::RichText::new(card.summary).small().color(p.weak));
        if let Some(footer) = card.footer {
            ui.add_space(2.0);
            let mut text = egui::RichText::new(footer).small().color(p.weak);
            if card.footer_monospace {
                text = text.monospace();
            }
            ui.label(text);
        }
    });
}
