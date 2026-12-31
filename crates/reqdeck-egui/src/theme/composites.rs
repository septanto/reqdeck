use super::{Palette, inline_input_frame, pill, pill_size};
use eframe::egui::{self, Color32, Vec2};

/// Output from [`inline_filter_bar`].
pub struct FilterBarResponse {
    pub changed: bool,
    pub dismissed: bool,
}

/// Configuration for [`inline_filter_bar`].
pub struct FilterBarConfig<'a> {
    pub id: egui::Id,
    pub hint: &'a str,
    pub badge: Option<(&'a str, Color32, Color32)>,
    pub clear_label: &'a str,
    pub request_focus: bool,
    /// When `true`, the trailing `×` button is always shown and Escape/click also sets
    /// `FilterBarResponse::dismissed`. When `false`, `×` only clears a non-empty query.
    pub dismissible: bool,
    /// Optional fixed outer width for toolbar-embedded filter bars.
    pub width: Option<f32>,
}

/// Shared recessed inline filter bar (`[query...] [badge?] [×]`) used across
/// Explorer, Request Cards, and Response Body/Headers panels.
pub fn inline_filter_bar(
    ui: &mut egui::Ui,
    query: &mut String,
    config: FilterBarConfig<'_>,
    p: &Palette,
) -> FilterBarResponse {
    let focused = ui.ctx().memory(|m| m.has_focus(config.id));
    let mut changed = false;
    let mut dismissed = false;

    inline_input_frame(p, focused)
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            if let Some(width) = config.width {
                ui.set_width((width - 18.0).max(94.0));
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let show_clear = config.dismissible || !query.is_empty();
                let badge_reserve = config
                    .badge
                    .map(|(text, _, _)| pill_size(ui, text).x + 6.0)
                    .unwrap_or(0.0);
                let clear_btn_width = if show_clear { 18.0 } else { 0.0 };
                let edit_width =
                    (ui.available_width() - badge_reserve - clear_btn_width - 8.0).max(40.0);

                let prev_len = query.len();
                let output = egui::TextEdit::singleline(query)
                    .id(config.id)
                    .frame(egui::Frame::NONE)
                    .align(egui::Align2::LEFT_CENTER)
                    .hint_text(egui::RichText::new(config.hint).color(p.weak))
                    .desired_width(edit_width)
                    .show(ui);
                if output.response.changed() || query.len() != prev_len {
                    changed = true;
                }

                if config.request_focus {
                    output.response.request_focus();
                }

                let mut trigger_clear = (output.response.has_focus()
                    || output.response.lost_focus())
                    && (config.dismissible || !query.is_empty())
                    && ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if show_clear {
                        let clear_resp = ui.add(
                            egui::Button::new(
                                crate::icons::rich(ui.ctx(), crate::icons::X)
                                    .size(12.0)
                                    .color(p.weak),
                            )
                            .frame(false)
                            .min_size(Vec2::splat(16.0)),
                        );
                        clear_resp.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::Button,
                                ui.is_enabled(),
                                config.clear_label,
                            )
                        });
                        let clear_tip = if config.dismissible {
                            "Clear and close filter"
                        } else {
                            "Clear filter"
                        };
                        if clear_resp.on_hover_text(clear_tip).clicked() {
                            trigger_clear = true;
                        }
                    }

                    if let Some((label, fg, bg)) = config.badge {
                        pill(ui, label, fg, bg);
                    }
                });

                if trigger_clear {
                    if !query.is_empty() {
                        query.clear();
                        changed = true;
                    }
                    if config.dismissible {
                        dismissed = true;
                    }
                }
            });
        });

    FilterBarResponse { changed, dismissed }
}

/// Widths of the two columns in a table of names and values (request and response headers).
#[derive(Clone, Copy, Debug)]
pub struct KvColumns {
    pub name: f32,
    pub value: f32,
}

impl KvColumns {
    pub const GAP: f32 = 12.0;

    /// Split `available` between the columns, after row padding, gaps, border, and a trailing
    /// button of `action_width`.
    pub fn compute(available: f32, action_width: f32) -> Self {
        let fixed = 12.0 + 4.0 + Self::GAP * 2.0 + action_width + 2.0;
        let fields = (available - fixed).max(120.0);
        let name = (fields * 0.4).min(160.0);
        Self {
            name,
            value: fields - name,
        }
    }
}

/// Centered subtle empty state with a primary message,
/// wrapped secondary hint, and optional small action button. Returns `true` if clicked.
pub fn empty_state(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: Option<&str>,
    action_button: Option<&str>,
    p: &Palette,
) -> bool {
    let mut clicked = false;
    let max_w = ui.available_width().max(120.0);
    ui.vertical_centered(|ui| {
        ui.set_width(max_w);
        ui.set_max_width(max_w);
        ui.add_space(16.0);
        ui.add(egui::Label::new(egui::RichText::new(title).size(15.0).color(p.text)).wrap());
        if let Some(sub) = subtitle {
            ui.add_space(4.0);
            let sub_max = (max_w - 20.0).clamp(100.0, 260.0);
            ui.allocate_ui_with_layout(
                Vec2::new(sub_max, 0.0),
                egui::Layout::top_down(egui::Align::Center),
                |ui| {
                    ui.set_max_width(sub_max);
                    ui.add(egui::Label::new(egui::RichText::new(sub).color(p.weak)).wrap());
                },
            );
        }
        if let Some(btn) = action_button {
            ui.add_space(10.0);
            if ui.add(egui::Button::new(btn).small()).clicked() {
                clicked = true;
            }
        }
    });
    clicked
}
