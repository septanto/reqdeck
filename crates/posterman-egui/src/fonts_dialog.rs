use crate::{
    fonts::{self, FontFamilyEntry, SystemFontCatalog},
    icons, theme,
};
use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Margin, Sense, Stroke, TextFormat,
    Vec2, text::LayoutJob,
};
use posterman_core::state::{
    DEFAULT_EDITOR_FONT_SIZE, FontPreferences, MAX_EDITOR_FONT_SIZE, MIN_EDITOR_FONT_SIZE,
    UiFontPreset, clamp_editor_font_size,
};

const FONT_SIZE_STEP: f32 = 0.5;
const LEFT_COL_WIDTH: f32 = 312.0;
const COL_GAP: f32 = 16.0;
const MONO_LIST_HEIGHT: f32 = 128.0;
const DEFAULT_MONO_LABEL: &str = "Hack (Default)";
const DEFAULT_MONO_LOWER: &str = "hack (default)";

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

pub struct FontsDialog {
    mono_picker: FamilyPickerState,
    mono_only: bool,
    pub warning: Option<String>,
}

impl Default for FontsDialog {
    fn default() -> Self {
        Self {
            mono_picker: FamilyPickerState::default(),
            mono_only: true,
            warning: None,
        }
    }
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
        let mono_search_id = egui::Id::unique("fonts_mono_search");

        let (_, should_close) = theme::show_modal(
            ctx,
            "fonts_settings",
            690.0,
            560.0,
            "Fonts",
            false,
            |ui, p| {
                ui.add_space(4.0);

                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = COL_GAP;

                    // --- Left column: controls ---
                    let left = ui.allocate_ui_with_layout(
                        Vec2::new(LEFT_COL_WIDTH, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(LEFT_COL_WIDTH);
                            self.show_left_controls(
                                ui,
                                mono_search_id,
                                prefs,
                                catalog,
                                p,
                                &mut outcome,
                            );
                        },
                    );
                    let left_height = left.response.rect.height();

                    // --- Right column: live mini-workspace preview ---
                    let right_width = ui.available_width().max(200.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(right_width, left_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(right_width);
                            show_live_workbench_preview(
                                ui,
                                prefs.editor_font_size,
                                right_width,
                                left_height,
                                p,
                            );
                        },
                    );
                });

                if let Some(warning) = &self.warning {
                    ui.add_space(8.0);
                    ui.colored_label(p.warning, warning);
                }

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let is_all_default = *prefs == FontPreferences::default();
                    if ui
                        .add_enabled(!is_all_default, egui::Button::new("Reset defaults"))
                        .clicked()
                    {
                        if prefs.ui_font != UiFontPreset::default() || prefs.mono_family.is_some() {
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

    fn show_left_controls(
        &mut self,
        ui: &mut egui::Ui,
        mono_search_id: egui::Id,
        prefs: &mut FontPreferences,
        catalog: Option<&SystemFontCatalog>,
        p: &theme::Palette,
        outcome: &mut FontsDialogOutcome,
    ) {
        // 1. Interface font (3×2 bundled preset grid)
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("Interface font")
                    .size(12.5)
                    .strong()
                    .color(p.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new("Bundled").small().color(p.weak));
            });
        });
        ui.add_space(5.0);

        let pill_gap = 6.0;
        let pill_width = (LEFT_COL_WIDTH - pill_gap * 2.0) / 3.0;
        for row_presets in UiFontPreset::ALL.chunks(3) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = pill_gap;
                for &preset in row_presets {
                    let selected = prefs.ui_font == preset;
                    if show_ui_preset_pill(ui, preset, selected, pill_width, p).clicked()
                        && !selected
                    {
                        prefs.ui_font = preset;
                        outcome.family_changed = true;
                        outcome.persist = true;
                    }
                }
            });
            ui.add_space(pill_gap);
        }

        ui.add_space(4.0);
        paint_hline(ui, p.border);
        ui.add_space(8.0);

        // 2. Editor font (system monospace picker)
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("Editor font")
                    .size(12.5)
                    .strong()
                    .color(p.text),
            );
            if catalog.is_some_and(|cat| !cat.mono_entries().is_empty()) {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.checkbox(
                        &mut self.mono_only,
                        egui::RichText::new("Mono only").small().color(p.weak),
                    );
                });
            }
        });
        ui.add_space(5.0);

        let mono_entries = catalog.map(|cat| {
            if !self.mono_only || cat.mono_entries().is_empty() {
                cat.all_entries()
            } else {
                cat.mono_entries()
            }
        });
        if show_mono_picker(
            ui,
            mono_search_id,
            &mut self.mono_picker,
            mono_entries,
            &mut prefs.mono_family,
            p,
        ) {
            outcome.family_changed = true;
            outcome.persist = true;
        }

        ui.add_space(10.0);

        // 3. Editor size stepper
        show_editor_size_row(ui, prefs, p, outcome);
    }
}

fn show_ui_preset_pill(
    ui: &mut egui::Ui,
    preset: UiFontPreset,
    selected: bool,
    width: f32,
    p: &theme::Palette,
) -> egui::Response {
    let size = Vec2::new(width, 29.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let (fill, stroke, text_color) = if selected {
        (p.tint(p.accent, 46), Stroke::new(1.0, p.accent), p.text)
    } else if response.hovered() {
        (p.widget_hover, Stroke::new(1.0, p.border), p.text)
    } else {
        (p.panel, Stroke::new(1.0, p.border), p.text)
    };

    let corner = CornerRadius::same(6);
    let painter = ui.painter();
    painter.rect_filled(rect, corner, fill);
    painter.rect_stroke(rect, corner, stroke, egui::StrokeKind::Inside);
    theme::paint_focus_ring(painter, rect, corner, &response, p);

    let preset_family = fonts::ui_preset_family(preset);
    let has_family = ui
        .ctx()
        .fonts(|f| f.definitions().families.contains_key(&preset_family));
    let font_id = FontId::new(
        12.0,
        if has_family {
            preset_family
        } else {
            FontFamily::Proportional
        },
    );
    let galley = painter.layout_no_wrap(preset.label().to_owned(), font_id, text_color);
    let text_pos = rect.center() - galley.size() * 0.5;
    painter.galley(text_pos, galley, text_color);

    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            selected,
            preset.label(),
        )
    });
    response
}

fn show_mono_picker(
    ui: &mut egui::Ui,
    search_id: egui::Id,
    state: &mut FamilyPickerState,
    entries: Option<&[FontFamilyEntry]>,
    selected: &mut Option<String>,
    p: &theme::Palette,
) -> bool {
    let mut changed = false;
    theme::inline_filter_bar(
        ui,
        &mut state.query,
        theme::FilterBarConfig {
            id: search_id,
            hint: "Search monospace fonts…",
            badge: None,
            clear_label: "Clear monospace font filter",
            request_focus: false,
            dismissible: false,
            width: None,
        },
        p,
    );
    ui.add_space(5.0);

    egui::Frame::new()
        .fill(p.text_edit)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(5, 4))
        .show(ui, |ui| {
            let Some(entries) = entries else {
                ui.set_min_height(MONO_LIST_HEIGHT);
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

            state.refresh(DEFAULT_MONO_LOWER, entries);
            let default_rows = usize::from(state.cached_show_default);
            let total_rows = default_rows + state.filtered_indices.len();

            if total_rows == 0 {
                ui.set_min_height(MONO_LIST_HEIGHT);
                ui.set_width(ui.available_width());
                ui.label(
                    egui::RichText::new("No matching system fonts")
                        .small()
                        .color(p.weak),
                );
                return;
            }

            let row_height = 24.0;
            egui::ScrollArea::vertical()
                .id_salt("mono_font_list")
                .max_height(MONO_LIST_HEIGHT)
                .min_scrolled_height(MONO_LIST_HEIGHT)
                .auto_shrink([false, false])
                .show_rows(ui, row_height, total_rows, |ui, row_range| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 1.0;
                    for row in row_range {
                        if state.cached_show_default && row == 0 {
                            let is_selected = selected.is_none();
                            if show_mono_list_row(ui, DEFAULT_MONO_LABEL, is_selected, p).clicked()
                                && !is_selected
                            {
                                *selected = None;
                                changed = true;
                            }
                        } else {
                            let entry = &entries[state.filtered_indices[row - default_rows]];
                            let is_selected = selected
                                .as_deref()
                                .is_some_and(|cur| cur.eq_ignore_ascii_case(&entry.name));
                            if show_mono_list_row(ui, &entry.name, is_selected, p).clicked()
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

fn show_mono_list_row(
    ui: &mut egui::Ui,
    label: &str,
    selected: bool,
    p: &theme::Palette,
) -> egui::Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 23.0), Sense::click());
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let corner = CornerRadius::same(5);
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, corner, p.tint(p.accent, 52));
    } else if response.hovered() {
        painter.rect_filled(rect, corner, p.hover_bg());
    }
    theme::paint_focus_ring(painter, rect, corner, &response, p);

    let fg = p.text;
    let check_reserve = if selected { 20.0 } else { 6.0 };
    let max_text_w = (rect.width() - 16.0 - check_reserve).max(40.0);
    let mut job = LayoutJob::single_section(
        label.to_owned(),
        TextFormat {
            font_id: FontId::monospace(12.0),
            color: fg,
            ..Default::default()
        },
    );
    job.wrap = egui::epaint::text::TextWrapping::truncate_at_width(max_text_w);
    let galley = painter.layout_job(job);
    let text_y = rect.center().y - galley.size().y * 0.5;
    painter.galley(egui::pos2(rect.left() + 8.0, text_y), galley, fg);

    if selected {
        let icon_font = icons::font(ui.ctx(), 11.5);
        let check_galley = painter.layout_no_wrap(icons::CHECK.to_owned(), icon_font, p.accent);
        let check_pos = egui::pos2(
            rect.right() - 8.0 - check_galley.size().x,
            rect.center().y - check_galley.size().y * 0.5,
        );
        painter.galley(check_pos, check_galley, p.accent);
    }

    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
    });
    response
}

fn show_editor_size_row(
    ui: &mut egui::Ui,
    prefs: &mut FontPreferences,
    p: &theme::Palette,
    outcome: &mut FontsDialogOutcome,
) {
    let prev_size = clamp_editor_font_size(prefs.editor_font_size);
    prefs.editor_font_size = prev_size;
    let mut button_clicked = false;
    let mut drag_committed = false;

    ui.horizontal(|ui| {
        let size_label = ui.label(
            egui::RichText::new("Editor size")
                .size(12.5)
                .strong()
                .color(p.text),
        );

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::Frame::new()
                .fill(p.text_edit)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::same(1))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let dec_enabled = prefs.editor_font_size > MIN_EDITOR_FONT_SIZE;
                        if show_stepper_button(
                            ui,
                            "−",
                            dec_enabled,
                            CornerRadius {
                                nw: 6,
                                sw: 6,
                                ne: 0,
                                se: 0,
                            },
                            p,
                        )
                        .on_hover_text("Decrease editor font size")
                        .clicked()
                        {
                            prefs.editor_font_size =
                                clamp_editor_font_size(prefs.editor_font_size - FONT_SIZE_STEP);
                            button_clicked = true;
                        }

                        paint_vline(ui, 24.0, p.border);

                        let drag_resp = ui
                            .scope(|ui| {
                                let visuals = ui.visuals_mut();
                                visuals.widgets.inactive.bg_fill = Color32::TRANSPARENT;
                                visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                                visuals.widgets.inactive.bg_stroke = Stroke::NONE;
                                visuals.widgets.hovered.bg_fill = p.hover_bg();
                                visuals.widgets.hovered.weak_bg_fill = p.hover_bg();
                                visuals.widgets.hovered.bg_stroke = Stroke::NONE;
                                ui.add_sized(
                                    Vec2::new(62.0, 24.0),
                                    egui::DragValue::new(&mut prefs.editor_font_size)
                                        .range(MIN_EDITOR_FONT_SIZE..=MAX_EDITOR_FONT_SIZE)
                                        .speed(FONT_SIZE_STEP)
                                        .fixed_decimals(1)
                                        .suffix(" px"),
                                )
                            })
                            .inner
                            .labelled_by(size_label.id);

                        drag_committed = drag_resp.drag_stopped()
                            || drag_resp.lost_focus()
                            || (drag_resp.changed()
                                && !drag_resp.dragged()
                                && !drag_resp.has_focus());

                        paint_vline(ui, 24.0, p.border);

                        let inc_enabled = prefs.editor_font_size < MAX_EDITOR_FONT_SIZE;
                        if show_stepper_button(
                            ui,
                            "+",
                            inc_enabled,
                            CornerRadius {
                                nw: 0,
                                sw: 0,
                                ne: 6,
                                se: 6,
                            },
                            p,
                        )
                        .on_hover_text("Increase editor font size")
                        .clicked()
                        {
                            prefs.editor_font_size =
                                clamp_editor_font_size(prefs.editor_font_size + FONT_SIZE_STEP);
                            button_clicked = true;
                        }
                    });
                });
        });
    });

    prefs.editor_font_size = clamp_editor_font_size(prefs.editor_font_size);
    if prefs.editor_font_size != prev_size {
        outcome.size_changed = true;
    }
    if button_clicked || drag_committed {
        outcome.persist = true;
    }
}

fn show_stepper_button(
    ui: &mut egui::Ui,
    label: &str,
    enabled: bool,
    corner: CornerRadius,
    p: &theme::Palette,
) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(28.0, 24.0), sense);
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let fill = if !enabled {
        p.widget
    } else if response.is_pointer_button_down_on() {
        p.widget_active
    } else if response.hovered() {
        p.widget_hover
    } else {
        p.widget
    };
    let fg = if enabled { p.text } else { p.weak };
    let painter = ui.painter();
    painter.rect_filled(rect, corner, fill);
    theme::paint_focus_ring(painter, rect, corner, &response, p);

    let galley = painter.layout_no_wrap(label.to_owned(), FontId::proportional(13.5), fg);
    painter.galley(rect.center() - galley.size() * 0.5, galley, fg);

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    response
}

fn show_live_workbench_preview(
    ui: &mut egui::Ui,
    editor_font_size: f32,
    width: f32,
    target_height: f32,
    p: &theme::Palette,
) {
    let mono_size = clamp_editor_font_size(editor_font_size);
    let inner_width = (width - 2.0).max(160.0);

    egui::Frame::new()
        .fill(p.panel)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::same(1))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.set_width(inner_width);

            // 1. Mini toolbar breadcrumb + status badge (UI font)
            let top_resp = egui::Frame::new()
                .fill(p.toolbar)
                .corner_radius(CornerRadius {
                    nw: 8,
                    ne: 8,
                    sw: 0,
                    se: 0,
                })
                .inner_margin(Margin::symmetric(11, 7))
                .show(ui, |ui| {
                    ui.set_width((inner_width - 22.0).max(80.0));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.label(egui::RichText::new("api /").size(11.5).color(p.weak));
                        ui.label(
                            egui::RichText::new("users.http")
                                .size(11.5)
                                .strong()
                                .color(p.text),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            theme::pill(ui, "200 OK · 24 ms", p.success, p.pill_bg(p.success));
                        });
                    });
                });

            paint_hline(ui, p.border);

            // 2. Mini tab strip (UI font)
            let mut active_tab_rect = egui::Rect::NOTHING;
            let tabs_resp = egui::Frame::new()
                .fill(p.panel)
                .inner_margin(Margin::symmetric(11, 6))
                .show(ui, |ui| {
                    ui.set_width((inner_width - 22.0).max(80.0));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 14.0;
                        let req = ui.label(
                            egui::RichText::new("Request")
                                .size(11.5)
                                .strong()
                                .color(p.text),
                        );
                        active_tab_rect = req.rect;
                        ui.label(egui::RichText::new("Headers (3)").size(11.5).color(p.weak));
                        ui.label(egui::RichText::new("Scripts").size(11.5).color(p.weak));
                    });
                });
            let tab_bottom = tabs_resp.response.rect.bottom();
            ui.painter().hline(
                active_tab_rect.x_range(),
                tab_bottom - 0.5,
                Stroke::new(2.0, p.accent),
            );

            paint_hline(ui, p.border);

            // Estimate response footer height so the middle `.http` pane stretches
            // smoothly down to match the left column height.
            let est_footer_height = 8.0 + 15.0 + 4.0 + (mono_size * 1.35) + 8.0 + 1.0;
            let used_top = top_resp.response.rect.height() + tabs_resp.response.rect.height() + 4.0;
            let editor_min_outer = (target_height - 2.0 - used_top - est_footer_height).max(84.0);

            // 3. Mini `.http` editor pane (Monospace font & size)
            egui::Frame::new()
                .fill(p.text_edit)
                .inner_margin(Margin::symmetric(11, 10))
                .show(ui, |ui| {
                    ui.set_width((inner_width - 22.0).max(80.0));
                    ui.set_min_height((editor_min_outer - 20.0).max(64.0));
                    let job = build_http_preview_job(
                        mono_size,
                        (inner_width - 22.0).max(80.0),
                        &p.syntax,
                    );
                    ui.label(job);
                });

            paint_hline(ui, p.border);

            // 4. Mini JSON response footer (UI caption + Monospace JSON)
            egui::Frame::new()
                .fill(p.bg)
                .corner_radius(CornerRadius {
                    nw: 0,
                    ne: 0,
                    sw: 8,
                    se: 8,
                })
                .inner_margin(Margin::symmetric(11, 8))
                .show(ui, |ui| {
                    ui.set_width((inner_width - 22.0).max(80.0));
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.label(
                        egui::RichText::new("Response · JSON · 0O1lI != === ->")
                            .size(11.0)
                            .color(p.weak),
                    );
                    let json_job = build_json_preview_job(
                        mono_size,
                        (inner_width - 22.0).max(80.0),
                        &p.syntax,
                    );
                    ui.label(json_job);
                });
        });
}

fn build_http_preview_job(
    mono_size: f32,
    wrap_width: f32,
    syn: &theme::SyntaxPalette,
) -> LayoutJob {
    let mut job = LayoutJob {
        wrap: egui::epaint::text::TextWrapping::truncate_at_width(wrap_width),
        ..Default::default()
    };
    let append = |job: &mut LayoutJob, text: &str, color: Color32| {
        job.append(
            text,
            0.0,
            TextFormat {
                font_id: FontId::monospace(mono_size),
                color,
                line_height: Some((mono_size * 1.48).round()),
                ..Default::default()
            },
        );
    };

    append(&mut job, "### Fetch active users\n", syn.comment);
    append(&mut job, "GET", syn.method);
    append(&mut job, " ", syn.plain);
    append(&mut job, "{{baseUrl}}", syn.variable);
    append(&mut job, "/v1/users?role=admin\n", syn.url);
    append(&mut job, "Accept:", syn.header);
    append(&mut job, " application/json\n", syn.plain);
    append(&mut job, "X-Trace-Id:", syn.header);
    append(&mut job, " ", syn.plain);
    append(&mut job, "{{traceId}}", syn.variable);
    job
}

fn build_json_preview_job(
    mono_size: f32,
    wrap_width: f32,
    syn: &theme::SyntaxPalette,
) -> LayoutJob {
    let mut job = LayoutJob {
        wrap: egui::epaint::text::TextWrapping::truncate_at_width(wrap_width),
        ..Default::default()
    };
    let append = |job: &mut LayoutJob, text: &str, color: Color32| {
        job.append(
            text,
            0.0,
            TextFormat {
                font_id: FontId::monospace(mono_size),
                color,
                ..Default::default()
            },
        );
    };

    append(&mut job, "{ ", syn.plain);
    append(&mut job, "\"id\"", syn.header);
    append(&mut job, ": ", syn.plain);
    append(&mut job, "\"usr_01H9\"", syn.string);
    append(&mut job, ", ", syn.plain);
    append(&mut job, "\"ok\"", syn.header);
    append(&mut job, ": ", syn.plain);
    append(&mut job, "true", syn.number);
    append(&mut job, " }", syn.plain);
    job
}

fn paint_hline(ui: &mut egui::Ui, color: Color32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, Stroke::new(1.0, color));
}

fn paint_vline(ui: &mut egui::Ui, height: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(1.0, height), Sense::hover());
    ui.painter()
        .vline(rect.center().x, rect.y_range(), Stroke::new(1.0, color));
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn dialog_switches_ui_preset_selects_mono_family_and_resets_defaults() {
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

        let mut h = Harness::builder().with_size([780.0, 620.0]).build_ui_state(
            |ui, state: &mut State| {
                if fonts::revision(ui.ctx()) == 0 {
                    fonts::apply_default(ui.ctx());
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

        // Switch bundled UI font preset from Geist to Inter and Noto Sans.
        h.get_by_label("Inter").click();
        h.run_steps(1);
        assert_eq!(h.state().prefs.ui_font, UiFontPreset::Inter);
        assert!(h.state().last_outcome.family_changed);
        assert!(h.state().last_outcome.persist);

        h.get_by_label("Noto Sans").click();
        h.run_steps(1);
        assert_eq!(h.state().prefs.ui_font, UiFontPreset::NotoSans);

        // Select the test font for Editor monospace font.
        h.get_by_label(&family).click();
        h.run_steps(1);
        assert_eq!(
            h.state().prefs.mono_family.as_deref(),
            Some(family.as_str())
        );

        // Reset defaults restores Geist + Hack (None) + 13.5px.
        h.get_by_label("Reset defaults").click();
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

        let mut h = Harness::builder().with_size([780.0, 620.0]).build_ui_state(
            |ui, state: &mut State| {
                if fonts::revision(ui.ctx()) == 0 {
                    fonts::apply_default(ui.ctx());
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
                    "Could not load monospace font \"Ghost Mono\"; using default.".into(),
                )),
                prefs: FontPreferences::default(),
                catalog: None,
                last_outcome: FontsDialogOutcome::default(),
            },
        );
        h.run_steps(2);

        assert!(h.query_by_label("Loading system fonts…").is_some());
        assert!(
            h.query_by_label("Could not load monospace font \"Ghost Mono\"; using default.")
                .is_some()
        );

        let mut db = fontdb::Database::new();
        db.load_font_data(icons::LUCIDE_TTF.to_vec());
        h.state_mut().catalog = Some(SystemFontCatalog::from_database(db));
        h.run_steps(2);
        assert!(h.query_by_label("Loading system fonts…").is_none());

        h.get_all_by_role(egui::accesskit::Role::TextInput)
            .next()
            .expect("mono search input")
            .focus();
        h.run_steps(1);
        h.event(egui::Event::Text("nomatch".into()));
        h.run_steps(2);
        assert_eq!(h.state().dialog.mono_picker.query, "nomatch");
        assert!(h.query_by_label("No matching system fonts").is_some());

        // First Escape clears the non-empty focused search box without closing.
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(h.state().dialog.mono_picker.query.is_empty());
        assert!(h.state().open);

        // Second Escape (with empty query) closes the dialog.
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(!h.state().open);
        assert!(h.state().last_outcome.close);
        assert!(h.state().last_outcome.persist);
    }
}
