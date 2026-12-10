use crate::{fonts::SystemFontCatalog, theme};
use eframe::egui;
use posterman_core::state::{
    DEFAULT_EDITOR_FONT_SIZE, FontPreferences, MAX_EDITOR_FONT_SIZE, MIN_EDITOR_FONT_SIZE,
    clamp_editor_font_size,
};

const FONT_SIZE_STEP: f32 = 0.5;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct FontsDialogOutcome {
    pub family_changed: bool,
    pub size_changed: bool,
    pub close: bool,
}

#[derive(Default)]
pub struct FontsDialog {
    main_query: String,
    mono_query: String,
    show_all_for_mono: bool,
    pub warning: Option<String>,
}

impl FontsDialog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        prefs: &mut FontPreferences,
        catalog: &SystemFontCatalog,
    ) -> FontsDialogOutcome {
        let mut outcome = FontsDialogOutcome::default();
        let escape =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));

        let (_, should_close) = theme::show_modal(
            ctx,
            "fonts_settings",
            560.0,
            540.0,
            "Fonts",
            true,
            |ui, p| {
                // --- Main (proportional) font ---
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Main font (UI)").strong().color(p.text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let reset_enabled = prefs.main_family.is_some();
                        if ui
                            .add_enabled(reset_enabled, egui::Button::new("Reset"))
                            .clicked()
                        {
                            prefs.main_family = None;
                            outcome.family_changed = true;
                        }
                        let active = prefs
                            .main_family
                            .as_deref()
                            .unwrap_or("Default (Ubuntu)");
                        ui.label(egui::RichText::new(active).small().color(p.weak));
                    });
                });
                ui.add_space(4.0);
                if show_family_picker(
                    ui,
                    "main_font",
                    "Default (Ubuntu)",
                    "Search system fonts…",
                    &mut self.main_query,
                    catalog.all_families(),
                    &mut prefs.main_family,
                ) {
                    outcome.family_changed = true;
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);

                // --- Monospace (editor) font ---
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Monospace font (Editor)")
                            .strong()
                            .color(p.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let reset_enabled = prefs.mono_family.is_some();
                        if ui
                            .add_enabled(reset_enabled, egui::Button::new("Reset"))
                            .clicked()
                        {
                            prefs.mono_family = None;
                            outcome.family_changed = true;
                        }
                        if !catalog.mono_families().is_empty() {
                            ui.checkbox(&mut self.show_all_for_mono, "Show all");
                        }
                        let active = prefs.mono_family.as_deref().unwrap_or("Default (Hack)");
                        ui.label(egui::RichText::new(active).small().color(p.weak));
                    });
                });
                ui.add_space(4.0);
                let mono_list = if self.show_all_for_mono || catalog.mono_families().is_empty() {
                    catalog.all_families()
                } else {
                    catalog.mono_families()
                };
                if show_family_picker(
                    ui,
                    "mono_font",
                    "Default (Hack)",
                    "Search monospace fonts…",
                    &mut self.mono_query,
                    mono_list,
                    &mut prefs.mono_family,
                ) {
                    outcome.family_changed = true;
                }

                ui.add_space(10.0);

                // --- Editor (monospace) font size ---
                ui.horizontal(|ui| {
                    let size_label = ui.label(
                        egui::RichText::new("Editor font size")
                            .strong()
                            .color(p.text),
                    );
                    ui.add_space(8.0);
                    let prev_size = prefs.editor_font_size;
                    if ui
                        .add_enabled(
                            prefs.editor_font_size > MIN_EDITOR_FONT_SIZE,
                            egui::Button::new("−"),
                        )
                        .on_hover_text("Decrease editor font size")
                        .clicked()
                    {
                        prefs.editor_font_size =
                            clamp_editor_font_size(prefs.editor_font_size - FONT_SIZE_STEP);
                    }
                    ui.add(
                        egui::Slider::new(
                            &mut prefs.editor_font_size,
                            MIN_EDITOR_FONT_SIZE..=MAX_EDITOR_FONT_SIZE,
                        )
                        .step_by(FONT_SIZE_STEP as f64)
                        .show_value(false),
                    )
                    .labelled_by(size_label.id);
                    ui.add(
                        egui::DragValue::new(&mut prefs.editor_font_size)
                            .range(MIN_EDITOR_FONT_SIZE..=MAX_EDITOR_FONT_SIZE)
                            .speed(FONT_SIZE_STEP)
                            .suffix(" px"),
                    )
                    .labelled_by(size_label.id);
                    if ui
                        .add_enabled(
                            prefs.editor_font_size < MAX_EDITOR_FONT_SIZE,
                            egui::Button::new("+"),
                        )
                        .on_hover_text("Increase editor font size")
                        .clicked()
                    {
                        prefs.editor_font_size =
                            clamp_editor_font_size(prefs.editor_font_size + FONT_SIZE_STEP);
                    }
                    let is_default_size =
                        (prefs.editor_font_size - DEFAULT_EDITOR_FONT_SIZE).abs() < f32::EPSILON;
                    if ui
                        .add_enabled(!is_default_size, egui::Button::new("Reset"))
                        .on_hover_text("Reset editor font size to default")
                        .clicked()
                    {
                        prefs.editor_font_size = DEFAULT_EDITOR_FONT_SIZE;
                    }
                    prefs.editor_font_size = clamp_editor_font_size(prefs.editor_font_size);
                    if (prefs.editor_font_size - prev_size).abs() >= f32::EPSILON {
                        outcome.size_changed = true;
                    }
                });

                ui.add_space(10.0);

                // --- Live preview ---
                egui::Frame::new()
                    .fill(p.faint)
                    .stroke(egui::Stroke::new(1.0, p.border))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            egui::RichText::new("Preview · Workspace · Headers · 200 OK")
                                .color(p.text),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(
                                "GET {{baseUrl}}/users?limit=25 HTTP/1.1\nAuthorization: Bearer {{token}}",
                            )
                            .monospace()
                            .color(p.text),
                        );
                    });

                if let Some(warning) = &self.warning {
                    ui.add_space(6.0);
                    ui.colored_label(p.warning, warning);
                }

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let is_all_default = *prefs == FontPreferences::default();
                    if ui
                        .add_enabled(!is_all_default, egui::Button::new("Reset all"))
                        .clicked()
                    {
                        if prefs.main_family.is_some() || prefs.mono_family.is_some() {
                            outcome.family_changed = true;
                        }
                        if (prefs.editor_font_size - DEFAULT_EDITOR_FONT_SIZE).abs()
                            >= f32::EPSILON
                        {
                            outcome.size_changed = true;
                        }
                        *prefs = FontPreferences::default();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(theme::primary(p, "Done")).clicked() {
                            outcome.close = true;
                        }
                    });
                });
            },
        );

        if escape || should_close {
            outcome.close = true;
        }
        outcome
    }
}

fn show_family_picker(
    ui: &mut egui::Ui,
    id_prefix: &str,
    default_label: &str,
    search_hint: &str,
    query: &mut String,
    families: &[String],
    selected: &mut Option<String>,
) -> bool {
    let mut changed = false;
    ui.add(
        egui::TextEdit::singleline(query)
            .id_salt(format!("{id_prefix}_search"))
            .hint_text(search_hint)
            .desired_width(f32::INFINITY),
    );
    ui.add_space(4.0);

    let needle = query.trim().to_ascii_lowercase();
    let p = theme::Palette::of(ui.ctx());
    egui::Frame::new()
        .fill(p.text_edit)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(egui::CornerRadius::same(7))
        .inner_margin(egui::Margin::symmetric(6, 4))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(format!("{id_prefix}_list"))
                .max_height(104.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let show_default = needle.is_empty()
                        || default_label.to_ascii_lowercase().contains(&needle);
                    if show_default
                        && ui
                            .selectable_label(selected.is_none(), default_label)
                            .clicked()
                        && selected.is_some()
                    {
                        *selected = None;
                        changed = true;
                    }
                    let mut matched_any = show_default;
                    for family in families {
                        if !needle.is_empty() && !family.to_ascii_lowercase().contains(&needle) {
                            continue;
                        }
                        matched_any = true;
                        let is_selected = selected
                            .as_deref()
                            .is_some_and(|cur| cur.eq_ignore_ascii_case(family));
                        if ui.selectable_label(is_selected, family).clicked() && !is_selected {
                            *selected = Some(family.clone());
                            changed = true;
                        }
                    }
                    if !matched_any {
                        ui.label(
                            egui::RichText::new("No matching system fonts")
                                .small()
                                .color(p.weak),
                        );
                    }
                });
        });

    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn dialog_selects_family_and_resets_all() {
        let mut db = fontdb::Database::new();
        db.load_font_data(icons::LUCIDE_TTF.to_vec());
        let catalog = SystemFontCatalog::from_database(db);
        let family = catalog.all_families()[0].clone();

        struct State {
            dialog: FontsDialog,
            prefs: FontPreferences,
            catalog: SystemFontCatalog,
            last_outcome: FontsDialogOutcome,
        }

        let mut h = Harness::builder()
            .with_size([700.0, 640.0])
            .build_ui_state(
                |ui, state: &mut State| {
                    state.last_outcome =
                        state
                            .dialog
                            .show(ui.ctx(), &mut state.prefs, &state.catalog);
                },
                State {
                    dialog: FontsDialog::new(),
                    prefs: FontPreferences::default(),
                    catalog,
                    last_outcome: FontsDialogOutcome::default(),
                },
            );
        h.run_steps(2);

        // Select the test font for Main font (first matching selectable label).
        let node = h.get_all_by_label(&family).next().expect("font item");
        node.click();
        h.run_steps(2);
        assert_eq!(h.state().prefs.main_family.as_deref(), Some(family.as_str()));

        // Reset all restores defaults.
        h.get_by_label("Reset all").click();
        h.run_steps(2);
        assert_eq!(h.state().prefs, FontPreferences::default());
    }
}
