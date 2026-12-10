use crate::{
    fonts::{FontFamilyEntry, SystemFontCatalog},
    theme,
};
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
    pub persist: bool,
    pub close: bool,
}

#[derive(Default)]
struct FamilyPickerState {
    query: String,
    initialized: bool,
    cached_needle: String,
    cached_source_len: usize,
    cached_show_default: bool,
    filtered_indices: Vec<usize>,
}

impl FamilyPickerState {
    fn refresh(&mut self, default_lower: &str, entries: &[FontFamilyEntry]) {
        let needle = self.query.trim().to_ascii_lowercase();
        if self.initialized
            && needle == self.cached_needle
            && entries.len() == self.cached_source_len
        {
            return;
        }
        self.initialized = true;
        self.cached_source_len = entries.len();
        self.cached_show_default = needle.is_empty() || default_lower.contains(&needle);
        self.filtered_indices.clear();
        for (idx, entry) in entries.iter().enumerate() {
            if needle.is_empty() || entry.lower.contains(&needle) {
                self.filtered_indices.push(idx);
            }
        }
        self.cached_needle = needle;
    }
}

#[derive(Default)]
pub struct FontsDialog {
    main_picker: FamilyPickerState,
    mono_picker: FamilyPickerState,
    show_all_for_mono: bool,
    pub warning: Option<String>,
}

impl FontsDialog {
    pub fn new(warning: Option<String>) -> Self {
        Self {
            warning,
            ..Self::default()
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        prefs: &mut FontPreferences,
        catalog: Option<&SystemFontCatalog>,
    ) -> FontsDialogOutcome {
        let mut outcome = FontsDialogOutcome::default();
        let main_search_id = egui::Id::unique("fonts_main_search");
        let mono_search_id = egui::Id::unique("fonts_mono_search");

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
                            outcome.persist = true;
                        }
                        let active = prefs.main_family.as_deref().unwrap_or("Default (Ubuntu)");
                        ui.label(egui::RichText::new(active).small().color(p.weak));
                    });
                });
                ui.add_space(4.0);
                if show_family_picker(
                    ui,
                    main_search_id,
                    "Clear main font filter",
                    "main_font_list",
                    "Default (Ubuntu)",
                    "default (ubuntu)",
                    "Search system fonts…",
                    &mut self.main_picker,
                    catalog.map(SystemFontCatalog::all_entries),
                    &mut prefs.main_family,
                ) {
                    outcome.family_changed = true;
                    outcome.persist = true;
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
                            outcome.persist = true;
                        }
                        if catalog.is_some_and(|cat| !cat.mono_entries().is_empty()) {
                            ui.checkbox(&mut self.show_all_for_mono, "Show all");
                        }
                        let active = prefs.mono_family.as_deref().unwrap_or("Default (Hack)");
                        ui.label(egui::RichText::new(active).small().color(p.weak));
                    });
                });
                ui.add_space(4.0);
                let mono_entries = catalog.map(|cat| {
                    if self.show_all_for_mono || cat.mono_entries().is_empty() {
                        cat.all_entries()
                    } else {
                        cat.mono_entries()
                    }
                });
                if show_family_picker(
                    ui,
                    mono_search_id,
                    "Clear monospace font filter",
                    "mono_font_list",
                    "Default (Hack)",
                    "default (hack)",
                    "Search monospace fonts…",
                    &mut self.mono_picker,
                    mono_entries,
                    &mut prefs.mono_family,
                ) {
                    outcome.family_changed = true;
                    outcome.persist = true;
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
                    let prev_size = clamp_editor_font_size(prefs.editor_font_size);
                    prefs.editor_font_size = prev_size;
                    let mut size_button_clicked = false;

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
                        size_button_clicked = true;
                    }
                    let slider_resp = ui
                        .add(
                            egui::Slider::new(
                                &mut prefs.editor_font_size,
                                MIN_EDITOR_FONT_SIZE..=MAX_EDITOR_FONT_SIZE,
                            )
                            .step_by(FONT_SIZE_STEP as f64)
                            .show_value(false),
                        )
                        .labelled_by(size_label.id);
                    let drag_resp = ui
                        .add(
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
                        size_button_clicked = true;
                    }
                    let is_default_size = prefs.editor_font_size == DEFAULT_EDITOR_FONT_SIZE;
                    if ui
                        .add_enabled(!is_default_size, egui::Button::new("Reset"))
                        .on_hover_text("Reset editor font size to default")
                        .clicked()
                    {
                        prefs.editor_font_size = DEFAULT_EDITOR_FONT_SIZE;
                        size_button_clicked = true;
                    }

                    prefs.editor_font_size = clamp_editor_font_size(prefs.editor_font_size);
                    if prefs.editor_font_size != prev_size {
                        outcome.size_changed = true;
                    }

                    let slider_committed = slider_resp.drag_stopped()
                        || slider_resp.lost_focus()
                        || (slider_resp.changed() && !slider_resp.dragged());
                    let drag_committed = drag_resp.drag_stopped()
                        || drag_resp.lost_focus()
                        || (drag_resp.changed() && !drag_resp.dragged() && !drag_resp.has_focus());
                    if size_button_clicked || slider_committed || drag_committed {
                        outcome.persist = true;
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
                        if prefs.editor_font_size != DEFAULT_EDITOR_FONT_SIZE {
                            outcome.size_changed = true;
                        }
                        *prefs = FontPreferences::default();
                        outcome.persist = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(theme::primary(p, "Done")).clicked() {
                            outcome.close = true;
                        }
                    });
                });
            },
        );

        if should_close {
            outcome.close = true;
        }
        if outcome.close {
            outcome.persist = true;
        }
        outcome
    }
}

#[allow(clippy::too_many_arguments)]
fn show_family_picker(
    ui: &mut egui::Ui,
    search_id: egui::Id,
    clear_label: &str,
    list_id_salt: &str,
    default_label: &str,
    default_lower: &str,
    search_hint: &str,
    state: &mut FamilyPickerState,
    entries: Option<&[FontFamilyEntry]>,
    selected: &mut Option<String>,
) -> bool {
    let mut changed = false;
    let p = theme::Palette::of(ui.ctx());
    theme::inline_filter_bar(
        ui,
        &mut state.query,
        theme::FilterBarConfig {
            id: search_id,
            hint: search_hint,
            badge: None,
            clear_label,
            request_focus: false,
            dismissible: false,
            width: None,
        },
        &p,
    );
    ui.add_space(4.0);

    egui::Frame::new()
        .fill(p.text_edit)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(egui::CornerRadius::same(7))
        .inner_margin(egui::Margin::symmetric(6, 4))
        .show(ui, |ui| {
            let Some(entries) = entries else {
                ui.set_min_height(104.0);
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        egui::RichText::new("Loading system fonts…")
                            .small()
                            .color(p.weak),
                    );
                });
                return;
            };

            state.refresh(default_lower, entries);
            let default_rows = usize::from(state.cached_show_default);
            let total_rows = default_rows + state.filtered_indices.len();

            if total_rows == 0 {
                ui.set_min_height(104.0);
                ui.set_width(ui.available_width());
                ui.label(
                    egui::RichText::new("No matching system fonts")
                        .small()
                        .color(p.weak),
                );
                return;
            }

            let row_height =
                ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().button_padding.y * 2.0;
            egui::ScrollArea::vertical()
                .id_salt(list_id_salt)
                .max_height(104.0)
                .auto_shrink([false, false])
                .show_rows(ui, row_height, total_rows, |ui, row_range| {
                    ui.set_width(ui.available_width());
                    for row in row_range {
                        if state.cached_show_default && row == 0 {
                            if ui
                                .selectable_label(selected.is_none(), default_label)
                                .clicked()
                                && selected.is_some()
                            {
                                *selected = None;
                                changed = true;
                            }
                        } else {
                            let entry = &entries[state.filtered_indices[row - default_rows]];
                            let is_selected = selected
                                .as_deref()
                                .is_some_and(|cur| cur.eq_ignore_ascii_case(&entry.name));
                            if ui.selectable_label(is_selected, &entry.name).clicked()
                                && !is_selected
                            {
                                *selected = Some(entry.name.clone());
                                changed = true;
                            }
                        }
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
        let family = catalog.all_entries()[0].name.clone();

        struct State {
            dialog: FontsDialog,
            prefs: FontPreferences,
            catalog: SystemFontCatalog,
            last_outcome: FontsDialogOutcome,
        }

        let mut h = Harness::builder().with_size([700.0, 640.0]).build_ui_state(
            |ui, state: &mut State| {
                if crate::fonts::revision(ui.ctx()) == 0 {
                    crate::fonts::apply_default(ui.ctx());
                }
                state.last_outcome =
                    state
                        .dialog
                        .show(ui.ctx(), &mut state.prefs, Some(&state.catalog));
            },
            State {
                dialog: FontsDialog::new(None),
                prefs: FontPreferences::default(),
                catalog,
                last_outcome: FontsDialogOutcome::default(),
            },
        );
        h.run_steps(2);

        // Select the test font for Main font (first matching selectable label).
        let node = h.get_all_by_label(&family).next().expect("font item");
        node.click();
        h.run_steps(1);
        assert_eq!(
            h.state().prefs.main_family.as_deref(),
            Some(family.as_str())
        );
        assert!(h.state().last_outcome.family_changed);
        assert!(h.state().last_outcome.persist);

        // Reset all restores defaults.
        h.get_by_label("Reset all").click();
        h.run_steps(1);
        assert_eq!(h.state().prefs, FontPreferences::default());
        assert!(h.state().last_outcome.persist);
    }

    #[test]
    fn dialog_shows_loading_placeholder_and_warning_and_escape_clears_search_first() {
        struct State {
            open: bool,
            dialog: FontsDialog,
            prefs: FontPreferences,
            catalog: Option<SystemFontCatalog>,
            last_outcome: FontsDialogOutcome,
        }

        let mut h = Harness::builder().with_size([700.0, 640.0]).build_ui_state(
            |ui, state: &mut State| {
                if crate::fonts::revision(ui.ctx()) == 0 {
                    crate::fonts::apply_default(ui.ctx());
                }
                if state.open {
                    let out = state
                        .dialog
                        .show(ui.ctx(), &mut state.prefs, state.catalog.as_ref());
                    if out.close {
                        state.open = false;
                    }
                    state.last_outcome = out;
                }
            },
            State {
                open: true,
                dialog: FontsDialog::new(Some(
                    "Could not load system font \"Ghost Sans\"; using default.".into(),
                )),
                prefs: FontPreferences::default(),
                catalog: None,
                last_outcome: FontsDialogOutcome::default(),
            },
        );
        h.run_steps(2);

        assert!(
            h.query_all_by_label("Loading system fonts…")
                .next()
                .is_some()
        );
        assert!(
            h.query_by_label("Could not load system font \"Ghost Sans\"; using default.")
                .is_some()
        );

        // Populate catalog, focus main search, type a query, then verify Escape clears query first.
        let mut db = fontdb::Database::new();
        db.load_font_data(icons::LUCIDE_TTF.to_vec());
        h.state_mut().catalog = Some(SystemFontCatalog::from_database(db));
        h.run_steps(2);
        assert!(
            h.query_all_by_label("Loading system fonts…")
                .next()
                .is_none()
        );

        h.get_all_by_role(egui::accesskit::Role::TextInput)
            .next()
            .expect("main search input")
            .focus();
        h.run_steps(1);
        h.event(egui::Event::Text("nomatch".into()));
        h.run_steps(2);
        assert_eq!(h.state().dialog.main_picker.query, "nomatch");
        assert!(h.query_by_label("No matching system fonts").is_some());

        // First Escape clears the non-empty focused search box without closing.
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(h.state().dialog.main_picker.query.is_empty());
        assert!(h.state().open);

        // Second Escape (with empty query) closes the dialog.
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(!h.state().open);
        assert!(h.state().last_outcome.close);
        assert!(h.state().last_outcome.persist);
    }
}
