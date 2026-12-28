//! Shared snippet insertion planning (re-exported from `reqdeck-core`),
//! snippet/quick-reference popovers, and hover doc tooltip rendering used by
//! both `http_snippets`/`http_tooltip` and `js_snippets`/`js_tooltip`.

use crate::{
    icons,
    theme::{self, Palette},
};
use eframe::egui;
pub use reqdeck_core::code_editor::snippet::{SnippetInsertion, plan_snippet_insertion};

/// A dynamic `# @name`-derived entry shown at the top of a Snippets popover.
pub struct NamedSnippetItem {
    pub label: String,
    pub badge: &'static str,
    pub hover: String,
    pub template: String,
    pub top_level: bool,
}

/// A single static snippet entry inside a categorized Snippets popover.
pub struct SnippetMenuEntry<'a> {
    pub label: &'a str,
    pub description: &'a str,
    pub template: &'a str,
    pub top_level: bool,
}

/// A named category of static snippets inside a Snippets popover.
pub struct SnippetCategoryGroup<'a> {
    pub label: &'a str,
    pub items: Vec<SnippetMenuEntry<'a>>,
}

/// Configuration for [`show_snippets_popover`].
pub struct SnippetsPopoverConfig<'a> {
    pub popup_id: egui::Id,
    pub button_label: &'a str,
    pub button_hover: &'a str,
    pub named_section_title: &'a str,
}

/// Render a snippets header dropdown with an optional `# @name` section and categorized
/// static snippets with hover previews. `build_items` is only invoked while the popover is open.
pub fn show_snippets_popover<'a>(
    ui: &mut egui::Ui,
    config: SnippetsPopoverConfig<'_>,
    p: &Palette,
    build_items: impl FnOnce() -> (Vec<NamedSnippetItem>, Vec<SnippetCategoryGroup<'a>>),
) -> Option<SnippetInsertion> {
    let open = egui::Popup::is_id_open(ui.ctx(), config.popup_id);
    let btn = theme::labeled_icon_button(ui, icons::PLUS, config.button_label, open, true, p)
        .on_hover_text(config.button_hover);

    let mut chosen = None;
    egui::Popup::menu(&btn)
        .id(config.popup_id)
        .align(egui::RectAlign::BOTTOM_START)
        .gap(6.0)
        .width(280.0)
        .frame(theme::dropdown_frame(p))
        .show(|ui| {
            let (named_items, groups) = build_items();
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 2.0);
            egui::ScrollArea::vertical()
                .max_height(380.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if !named_items.is_empty() {
                        theme::dropdown_section(ui, config.named_section_title, p);
                        for item in named_items {
                            let resp = theme::dropdown_item(
                                ui,
                                icons::SEND,
                                &item.label,
                                Some(item.badge),
                                true,
                                Some(p.accent),
                                p,
                            )
                            .on_hover_text(item.hover);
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
                            let preview = reqdeck_core::code_editor::expand_snippet(
                                snippet.template,
                                "",
                                "\n",
                            )
                            .text;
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
                                    template: snippet.template.to_owned(),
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

/// Configuration for [`show_reference_popover`].
pub struct ReferencePopoverConfig<'a> {
    pub popup_id: egui::Id,
    pub button_label: &'a str,
    pub button_hover: &'a str,
    pub filter_hint: &'a str,
    pub empty_message: &'a str,
}

/// Render a searchable quick-reference popover (`Syntax` or `API`) and let `render_sections`
/// populate matching sections.
pub fn show_reference_popover(
    ui: &mut egui::Ui,
    filter: &mut String,
    config: ReferencePopoverConfig<'_>,
    p: &Palette,
    render_sections: impl FnOnce(&mut egui::Ui, &str, &mut bool, &mut Option<SnippetInsertion>),
) -> Option<SnippetInsertion> {
    let open = egui::Popup::is_id_open(ui.ctx(), config.popup_id);
    let btn = theme::labeled_icon_button(ui, icons::CODE, config.button_label, open, true, p)
        .on_hover_text(config.button_hover);

    let mut chosen = None;
    egui::Popup::menu(&btn)
        .id(config.popup_id)
        .align(egui::RectAlign::BOTTOM_START)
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
                ui.label(
                    egui::RichText::new(card.title)
                        .monospace()
                        .strong()
                        .color(p.accent),
                );
                ui.label(
                    egui::RichText::new(format!("-> {ret}"))
                        .monospace()
                        .small()
                        .color(p.weak),
                );
            });
        } else {
            ui.label(
                egui::RichText::new(card.title)
                    .monospace()
                    .strong()
                    .color(p.accent),
            );
        }
        ui.add_space(3.0);
        ui.label(egui::RichText::new(card.summary).small().color(p.text));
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
