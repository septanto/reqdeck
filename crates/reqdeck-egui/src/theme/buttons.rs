use super::{Palette, galley, galley_truncated, paint_focus_ring, text_size};
use eframe::egui::{self, Color32, CornerRadius, FontId, Sense, Stroke, Vec2, WidgetText};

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
    paint_centered_glyph(ui, ui.painter(), spec.icon, &icon_font, fg, rect.center());

    response
}

/// Paint a single icon or text glyph centered at `center`.
pub fn paint_centered_glyph(
    ui: &egui::Ui,
    painter: &egui::Painter,
    glyph: &str,
    font: &FontId,
    color: Color32,
    center: egui::Pos2,
) {
    let icon_galley = galley(ui, glyph, font, color);
    painter.galley(center - icon_galley.size() / 2.0, icon_galley, color);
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
