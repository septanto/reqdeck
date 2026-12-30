use super::{Palette, galley, galley_truncated, paint_focus_ring, text_size};
use eframe::egui::{
    self, Color32, CornerRadius, FontId, Sense, Stroke, Vec2, WidgetText, text::LayoutJob,
};

// Buttons ----------------------------------------------------------------

/// Accent-filled primary action button.
pub fn primary(p: &Palette, text: impl Into<WidgetText>) -> egui::Button<'static> {
    egui::Button::new(text.into().color(p.on_accent).strong())
        .fill(p.accent)
        .stroke(Stroke::NONE)
        .corner_radius(7.0)
}

/// Danger-filled destructive action button.
pub fn danger(p: &Palette, text: impl Into<WidgetText>) -> egui::Button<'static> {
    egui::Button::new(text.into().color(p.on_accent).strong())
        .fill(p.danger)
        .stroke(Stroke::NONE)
        .corner_radius(7.0)
}

// Parameterized square icon buttons --------------------------------------

#[derive(Clone, Copy)]
enum IconButtonTone {
    Standard {
        active: bool,
    },
    /// Like `Standard`, but an active button is only tinted, without a background.
    Quiet {
        active: bool,
    },
    Danger,
}

struct IconButtonSpec<'a> {
    icon: &'a str,
    label: &'a str,
    size: Vec2,
    icon_size: f32,
    radius: u8,
    enabled: bool,
    tone: IconButtonTone,
    /// Paint the glyph even when the pointer is elsewhere. Hidden buttons stay interactive and
    /// accessible, and appear on hover or keyboard focus.
    revealed: bool,
}

fn square_icon_button(ui: &mut egui::Ui, spec: &IconButtonSpec<'_>, p: &Palette) -> egui::Response {
    let sense = if spec.enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(spec.size, sense);
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, spec.enabled, spec.label));
    let hovered = response.hovered();
    let pressed = response.is_pointer_button_down_on();
    if !(spec.revealed || hovered || response.has_focus()) {
        return response;
    }

    let (bg, fg) = if !spec.enabled {
        (Color32::TRANSPARENT, p.tint(p.weak, 95))
    } else {
        match spec.tone {
            IconButtonTone::Standard { active } | IconButtonTone::Quiet { active } => {
                let filled = matches!(spec.tone, IconButtonTone::Standard { .. });
                let bg = if active && filled {
                    p.pill_bg(p.accent)
                } else if pressed {
                    p.widget_active
                } else if hovered {
                    p.surface_hover()
                } else {
                    Color32::TRANSPARENT
                };
                let fg = if active {
                    p.accent
                } else if hovered {
                    p.text
                } else {
                    p.weak
                };
                (bg, fg)
            }
            IconButtonTone::Danger => {
                let bg = if hovered {
                    p.active_tint(p.danger)
                } else {
                    Color32::TRANSPARENT
                };
                let fg = if hovered { p.danger } else { p.weak };
                (bg, fg)
            }
        }
    };

    let radius = CornerRadius::same(spec.radius);
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, radius, bg);
    }
    paint_focus_ring(ui.painter(), rect, radius, &response, p);

    let icon_font = crate::icons::font(ui.ctx(), spec.icon_size);
    let icon_galley = galley(ui, spec.icon, &icon_font, fg);
    let pos = rect.center() - icon_galley.size() / 2.0;
    ui.painter().galley(pos, icon_galley, fg);

    response
}

/// 28×28 borderless Lucide icon button for toolbars and panel headers.
pub fn toolbar_icon_button(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    active: bool,
    enabled: bool,
    p: &Palette,
) -> egui::Response {
    square_icon_button(
        ui,
        &IconButtonSpec {
            icon,
            label,
            size: Vec2::splat(CONTROL_HEIGHT),
            icon_size: 16.0,
            radius: 6,
            enabled,
            tone: IconButtonTone::Standard { active },
            revealed: true,
        },
        p,
    )
}

/// [`toolbar_icon_button`] whose glyph is only painted while `revealed`, hovered, or focused.
pub fn quiet_icon_button(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    active: bool,
    enabled: bool,
    revealed: bool,
    p: &Palette,
) -> egui::Response {
    square_icon_button(
        ui,
        &IconButtonSpec {
            icon,
            label,
            size: Vec2::splat(CONTROL_HEIGHT),
            icon_size: 16.0,
            radius: 6,
            enabled,
            tone: IconButtonTone::Quiet { active },
            revealed: revealed || active,
        },
        p,
    )
}

/// Compact borderless Lucide icon button used in panel headers and toolbars.
pub fn icon_button(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    active: bool,
    enabled: bool,
    p: &Palette,
) -> egui::Response {
    square_icon_button(
        ui,
        &IconButtonSpec {
            icon,
            label,
            size: Vec2::splat(22.0),
            icon_size: 13.5,
            radius: 6,
            enabled,
            tone: IconButtonTone::Standard { active },
            revealed: true,
        },
        p,
    )
}

/// Compact borderless dismiss/remove Lucide icon button that highlights with `p.danger` on hover.
pub fn danger_icon_button(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    size: Vec2,
    p: &Palette,
) -> egui::Response {
    square_icon_button(
        ui,
        &IconButtonSpec {
            icon,
            label,
            size,
            icon_size: if size.y >= CONTROL_HEIGHT { 16.0 } else { 12.0 },
            radius: 5,
            enabled: ui.is_enabled(),
            tone: IconButtonTone::Danger,
            revealed: true,
        },
        p,
    )
}

/// Compact dismiss/remove Lucide icon button whose visual glyph stays hidden until
/// `revealed` (for example, when its parent row is hovered) or the button itself is hovered/focused,
/// while remaining interactive and present in the accessibility tree.
pub fn hover_danger_icon_button(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    size: Vec2,
    revealed: bool,
    p: &Palette,
) -> egui::Response {
    let enabled = ui.is_enabled();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let hovered = response.hovered();
    let visible = revealed || hovered || response.has_focus();

    if visible {
        let radius = CornerRadius::same(5);
        if enabled && hovered {
            ui.painter()
                .rect_filled(rect, radius, p.active_tint(p.danger));
        }
        paint_focus_ring(ui.painter(), rect, radius, &response, p);
        let fg = if !enabled {
            p.tint(p.weak, 95)
        } else if hovered {
            p.danger
        } else {
            p.weak
        };
        let icon_font = crate::icons::font(ui.ctx(), 12.0);
        let icon_galley = galley(ui, icon, &icon_font, fg);
        let pos = rect.center() - icon_galley.size() / 2.0;
        ui.painter().galley(pos, icon_galley, fg);
    }

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    response
}

// Badges & pills ----------------------------------------------------------

/// A small non-interactive rounded badge, e.g. `200 OK` or `Modified`.
pub fn pill(
    ui: &mut egui::Ui,
    text: impl Into<WidgetText>,
    fg: Color32,
    bg: Color32,
) -> egui::Response {
    let text: WidgetText = text.into();
    let label = text.text();
    pill_with_sense(ui, label, label, fg, bg, Sense::hover())
}

/// A small clickable rounded badge used inside clickable card headers.
pub fn clickable_pill(
    ui: &mut egui::Ui,
    text: impl Into<WidgetText>,
    fg: Color32,
    bg: Color32,
) -> egui::Response {
    let text: WidgetText = text.into();
    let label = text.text();
    pill_with_sense(ui, label, label, fg, bg, Sense::click())
}

/// Measure the rendered size of [`pill`] for a given string without allocating space.
pub fn pill_size(ui: &egui::Ui, text: &str) -> Vec2 {
    let font = FontId::proportional(11.0);
    text_size(ui, text, &font) + Vec2::new(16.0, 7.0)
}

fn pill_with_sense(
    ui: &mut egui::Ui,
    label: &str,
    accessible_label: &str,
    fg: Color32,
    bg: Color32,
    sense: Sense,
) -> egui::Response {
    let font = FontId::proportional(11.0);
    let job = LayoutJob::simple(label.to_owned(), font, fg, f32::INFINITY);
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let size = galley.size() + Vec2::new(16.0, 7.0);
    let (rect, response) = ui.allocate_exact_size(size, sense);
    ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
    let pos = rect.left_top() + Vec2::new(8.0, (size.y - galley.size().y) / 2.0);
    ui.painter().galley(pos, galley, fg);
    if sense.senses_click() {
        let p = Palette::of(ui.ctx());
        paint_focus_ring(ui.painter(), rect, CornerRadius::same(8), &response, &p);
    }
    let widget_type = if sense.senses_click() {
        egui::Role::Button
    } else {
        egui::Role::Label
    };
    response
        .widget_info(|| egui::WidgetInfo::labeled(widget_type, ui.is_enabled(), accessible_label));
    response
}

/// HTTP method (or `ERR` when `method` is `None`) as plain colored text in a fixed-width slot,
/// so request titles line up across rows. Clicks fall through to the caller.
pub fn method_text(
    ui: &mut egui::Ui,
    method: Option<&str>,
    slot_width: f32,
    p: &Palette,
) -> egui::Response {
    let (label, color) = match method {
        Some(method) => (method, super::method_color(method, p)),
        None => ("ERR", p.danger),
    };
    let text = galley(ui, label, &FontId::proportional(11.0), color);
    let size = Vec2::new((text.size().x + 8.0).max(slot_width), text.size().y);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    paint_focus_ring(ui.painter(), rect, CornerRadius::same(4), &response, p);
    ui.painter().galley(rect.left_top(), text, color);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    response
}

// Text buttons & toggles ---------------------------------------------------

/// Height shared by text buttons, icon buttons, and single-line inputs in headers.
pub const CONTROL_HEIGHT: f32 = 28.0;
const TEXT_BUTTON_PAD_X: f32 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonTone {
    /// Filled accent button: the single main action of a view.
    Primary,
    /// Bordered neutral button.
    Secondary,
    /// Borderless muted button.
    Ghost,
}

/// Rendered footprint of [`text_button`], so replacement states (like a sending spinner)
/// avoid horizontal layout jank.
pub fn text_button_size(ui: &egui::Ui, label: &str) -> Vec2 {
    let label_size = text_size(ui, label, &FontId::proportional(13.0));
    Vec2::new(label_size.x + TEXT_BUTTON_PAD_X * 2.0, CONTROL_HEIGHT)
}

/// Plain text button in one of three tones. `open` marks a button whose menu is showing.
pub fn text_button(
    ui: &mut egui::Ui,
    label: &str,
    tone: ButtonTone,
    open: bool,
    enabled: bool,
    p: &Palette,
) -> egui::Response {
    text_button_accessible(ui, label, label, tone, open, enabled, p)
}

/// [`text_button`] with a distinct accessible label for truncated display text.
pub fn text_button_accessible(
    ui: &mut egui::Ui,
    label: &str,
    accessible_label: &str,
    tone: ButtonTone,
    open: bool,
    enabled: bool,
    p: &Palette,
) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(text_button_size(ui, label), sense);
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();

    let (bg, border, fg) = match tone {
        _ if !enabled && tone != ButtonTone::Ghost => (
            p.tint(p.weak, if p.dark { 20 } else { 16 }),
            Color32::TRANSPARENT,
            p.tint(p.weak, 130),
        ),
        ButtonTone::Primary => {
            let bg = if pressed {
                p.tint(p.accent, 200)
            } else if hovered {
                p.tint(p.accent, 225)
            } else {
                p.accent
            };
            (bg, Color32::TRANSPARENT, p.on_accent)
        }
        ButtonTone::Secondary => {
            let bg = if pressed || open {
                p.widget_active
            } else if hovered {
                p.widget_hover
            } else {
                p.widget
            };
            (bg, p.border, p.text)
        }
        ButtonTone::Ghost => {
            let bg = if pressed {
                p.widget_active
            } else if hovered || open {
                p.surface_hover()
            } else {
                Color32::TRANSPARENT
            };
            let fg = if !enabled {
                p.tint(p.weak, 95)
            } else if hovered || open {
                p.text
            } else {
                p.weak
            };
            (bg, Color32::TRANSPARENT, fg)
        }
    };
    let radius = CornerRadius::same(6);
    ui.painter().rect(
        rect,
        radius,
        bg,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    paint_focus_ring(ui.painter(), rect, radius, &response, p);
    let text = galley(ui, label, &FontId::proportional(13.0), fg);
    ui.painter()
        .galley(rect.center() - text.size() / 2.0, text, fg);
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, accessible_label));
    response
}

/// `⋯` overflow button that opens a menu of secondary actions. `active` tints the dots, for
/// when a setting inside the menu currently changes what is shown.
pub fn more_button(
    ui: &mut egui::Ui,
    label: &str,
    open: bool,
    active: bool,
    p: &Palette,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(CONTROL_HEIGHT), Sense::click());
    let radius = CornerRadius::same(6);
    if response.hovered() || open {
        ui.painter().rect_filled(rect, radius, p.surface_hover());
    }
    paint_focus_ring(ui.painter(), rect, radius, &response, p);
    let color = if active {
        p.accent
    } else if response.hovered() || open {
        p.text
    } else {
        p.weak
    };
    for dx in [-5.0, 0.0, 5.0] {
        ui.painter()
            .circle_filled(rect.center() + Vec2::new(dx, 0.0), 1.5, color);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    response
}

/// Clickable plain text without button chrome (file header script state, status bar problems).
pub fn text_link(
    ui: &mut egui::Ui,
    label: &str,
    size: f32,
    color: Color32,
    p: &Palette,
) -> egui::Response {
    let text = galley(ui, label, &FontId::proportional(size), color);
    let (rect, response) = ui.allocate_exact_size(text.size(), Sense::click());
    let radius = CornerRadius::same(3);
    paint_focus_ring(ui.painter(), rect.expand(2.0), radius, &response, p);
    ui.painter().galley(rect.min, text, color);
    if response.hovered() {
        ui.painter()
            .hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, color));
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    response
}

/// Panel tab: plain text with a short accent underline when selected.
pub fn tab(ui: &mut egui::Ui, label: &str, selected: bool, p: &Palette) -> egui::Response {
    tab_with_dot(ui, label, label, selected, None, 32.0, p)
}

/// Tab inside a card. When `dot_description` is `Some` and the tab is unselected, a small
/// indicator dot is shown with that accessibility description.
pub fn card_tab(
    ui: &mut egui::Ui,
    label: &str,
    accessible_label: &str,
    selected: bool,
    dot_description: Option<&str>,
    p: &Palette,
) -> egui::Response {
    let dot = (!selected).then_some(dot_description).flatten();
    tab_with_dot(
        ui,
        label,
        accessible_label,
        selected,
        dot,
        CONTROL_HEIGHT,
        p,
    )
}

fn tab_with_dot(
    ui: &mut egui::Ui,
    label: &str,
    accessible_label: &str,
    selected: bool,
    dot_description: Option<&str>,
    height: f32,
    p: &Palette,
) -> egui::Response {
    const DOT_GAP: f32 = 6.0;
    const DOT_SIZE: f32 = 5.0;
    let dot = dot_description.is_some();
    let text = galley(ui, label, &FontId::proportional(13.0), Color32::PLACEHOLDER);
    let text_width = text.size().x;
    let width = text_width + if dot { DOT_GAP + DOT_SIZE } else { 0.0 };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    if dot {
        ui.painter().circle_filled(
            egui::pos2(
                rect.left() + text_width + DOT_GAP + DOT_SIZE / 2.0,
                rect.center().y,
            ),
            DOT_SIZE / 2.0,
            p.accent,
        );
    }
    paint_focus_ring(
        ui.painter(),
        rect.expand2(Vec2::new(3.0, -2.0)),
        CornerRadius::same(4),
        &response,
        p,
    );
    let fg = if selected || response.hovered() {
        p.text
    } else {
        p.weak
    };
    ui.painter().galley(
        egui::pos2(rect.left(), rect.center().y - text.size().y / 2.0),
        text,
        fg,
    );
    if selected {
        let underline = egui::Rect::from_min_size(
            egui::pos2(rect.left(), rect.bottom() - 2.0),
            Vec2::new(20.0, 2.0),
        );
        ui.painter()
            .rect_filled(underline, CornerRadius::same(1), p.accent);
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            selected,
            accessible_label,
        )
    });
    if let Some(description) = dot_description {
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_description(description);
        });
    }
    response
}

/// Compact tooltips: small text with an optional muted keyboard shortcut.
pub trait Tip {
    fn tip(self, text: impl Into<String>, shortcut: Option<&str>) -> Self;
}

impl Tip for egui::Response {
    fn tip(self, text: impl Into<String>, shortcut: Option<&str>) -> Self {
        self.on_hover_ui(|ui| {
            let p = Palette::of(ui.ctx());
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(text).small().color(p.text));
                if let Some(shortcut) = shortcut {
                    ui.label(egui::RichText::new(shortcut).small().color(p.weak));
                }
            });
        })
    }
}

const SEGMENTED_INNER_PAD: f32 = 2.0;

/// Two-option segmented text toggle (e.g. `Cards | Raw`) that allocates its exact intrinsic
/// width so it aligns cleanly inside `right_to_left` panel headers.
pub fn segmented_toggle(
    ui: &mut egui::Ui,
    first: (&str, bool),
    second: (&str, bool),
    p: &Palette,
) -> (egui::Response, egui::Response) {
    let first_w = text_button_size(ui, first.0).x;
    let second_w = text_button_size(ui, second.0).x;
    let pad = SEGMENTED_INNER_PAD;
    let (track, _) = ui.allocate_exact_size(
        Vec2::new(first_w + second_w + pad * 2.0, CONTROL_HEIGHT),
        Sense::hover(),
    );
    ui.painter().rect(
        track,
        CornerRadius::same(6),
        p.panel,
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );
    let inner = track.shrink(pad);
    let (left, right) = inner.split_left_right_at_x(inner.left() + first_w);
    (
        paint_segment(ui, left, first.0, first.1, p),
        paint_segment(ui, right, second.0, second.1, p),
    )
}

fn paint_segment(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    label: &str,
    selected: bool,
    p: &Palette,
) -> egui::Response {
    let id = ui.make_persistent_id(("segmented_btn", label));
    let response = ui.interact(rect, id, Sense::click());
    let radius = CornerRadius::same(4);
    if selected {
        ui.painter()
            .rect_filled(rect, radius, p.tint(p.accent, if p.dark { 42 } else { 26 }));
    }
    paint_focus_ring(ui.painter(), rect, radius, &response, p);
    let fg = if selected {
        p.accent
    } else if response.hovered() {
        p.text
    } else {
        p.weak
    };
    let text = galley(ui, label, &FontId::proportional(13.0), fg);
    ui.painter()
        .galley(rect.center() - text.size() / 2.0, text, fg);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
    });
    response
}

// Shared composite patterns (filter bar, kv table header, empty state) ----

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
    let stroke_color = if focused { p.accent } else { p.border };
    let mut changed = false;
    let mut dismissed = false;

    egui::Frame::new()
        .fill(p.text_edit)
        .corner_radius(6)
        .stroke(Stroke::new(1.0, stroke_color))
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

/// A tiny status indicator dot.
pub fn status_dot(ui: &mut egui::Ui, color: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, color);
    response
}

/// A quiet section label, e.g. `Headers`.
pub fn section(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let p = Palette::of(ui.ctx());
    ui.label(egui::RichText::new(text).color(p.weak))
}

/// Build a single-line truncated [`LayoutJob`] where characters at sorted 0-based char indices
/// in `matched_indices` are highlighted with `highlight_color`.
pub fn highlighted_layout_job(
    text: &str,
    matched_indices: &[usize],
    font: FontId,
    base_color: Color32,
    highlight_color: Color32,
    max_width: f32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = max_width.max(1.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');

    let base_fmt = egui::TextFormat {
        font_id: font.clone(),
        color: base_color,
        ..Default::default()
    };
    if matched_indices.is_empty() {
        job.append(text, 0.0, base_fmt);
        return job;
    }

    let hi_fmt = egui::TextFormat {
        font_id: font,
        color: highlight_color,
        ..Default::default()
    };

    let mut match_pos = 0usize;
    let mut run_start = 0usize;
    let mut run_highlighted = false;

    for (char_idx, (byte_idx, _)) in text.char_indices().enumerate() {
        while match_pos < matched_indices.len() && matched_indices[match_pos] < char_idx {
            match_pos += 1;
        }
        let is_hit = match_pos < matched_indices.len() && matched_indices[match_pos] == char_idx;
        if byte_idx == 0 {
            run_highlighted = is_hit;
        } else if is_hit != run_highlighted {
            job.append(
                &text[run_start..byte_idx],
                0.0,
                if run_highlighted {
                    hi_fmt.clone()
                } else {
                    base_fmt.clone()
                },
            );
            run_start = byte_idx;
            run_highlighted = is_hit;
        }
    }
    if run_start < text.len() {
        job.append(
            &text[run_start..],
            0.0,
            if run_highlighted { hi_fmt } else { base_fmt },
        );
    }
    job
}

/// Muted value with a chevron that opens a list of alternatives, truncated to the space left.
pub fn picker_button(
    ui: &mut egui::Ui,
    value: &str,
    accessible_label: &str,
    open: bool,
    enabled: bool,
    p: &Palette,
) -> egui::Response {
    let color = if !enabled {
        p.tint(p.weak, 95)
    } else if open {
        p.text
    } else {
        p.weak
    };
    let chevron = galley(
        ui,
        crate::icons::CHEVRON_DOWN,
        &crate::icons::font(ui.ctx(), 16.0),
        color,
    );
    let pad = 8.0;
    let max_w = (ui.available_width() - pad * 3.0 - chevron.size().x).max(24.0);
    let text = galley_truncated(ui, value, max_w, &FontId::proportional(13.0), color);
    let width = pad * 3.0 + text.size().x + chevron.size().x;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, CONTROL_HEIGHT), sense);
    let radius = CornerRadius::same(6);
    if enabled && (open || response.hovered()) {
        ui.painter().rect_filled(rect, radius, p.surface_hover());
    }
    paint_focus_ring(ui.painter(), rect, radius, &response, p);
    let cy = rect.center().y;
    ui.painter().galley(
        egui::pos2(rect.left() + pad, cy - text.size().y / 2.0),
        text,
        color,
    );
    ui.painter().galley(
        egui::pos2(
            rect.right() - pad - chevron.size().x,
            cy - chevron.size().y / 2.0,
        ),
        chevron,
        color,
    );
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, accessible_label));
    response
}
