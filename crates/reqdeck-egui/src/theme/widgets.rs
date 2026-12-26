use super::{Palette, galley, paint_focus_ring, table_header_frame, text_size};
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
    Standard { active: bool },
    Accent,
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
    badge: Option<Color32>,
}

fn square_icon_button(ui: &mut egui::Ui, spec: &IconButtonSpec<'_>, p: &Palette) -> egui::Response {
    let sense = if spec.enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(spec.size, sense);
    let hovered = response.hovered();
    let pressed = response.is_pointer_button_down_on();

    let (bg, fg) = if !spec.enabled {
        (Color32::TRANSPARENT, p.tint(p.weak, 95))
    } else {
        match spec.tone {
            IconButtonTone::Standard { active } => {
                let bg = if active {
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
                } else if hovered || spec.badge.is_some() {
                    p.text
                } else {
                    p.weak
                };
                (bg, fg)
            }
            IconButtonTone::Accent => {
                let bg = if pressed {
                    p.accent
                } else if hovered {
                    p.hover_tint(p.accent)
                } else {
                    p.active_tint(p.accent)
                };
                let fg = if pressed { p.on_accent } else { p.accent };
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

    if spec.enabled
        && let Some(badge_color) = spec.badge
    {
        let dot_center = egui::pos2(rect.right() - 5.5, rect.top() + 5.5);
        ui.painter().circle_filled(dot_center, 3.0, badge_color);
    }

    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, spec.enabled, spec.label));
    response
}

/// 26×26 borderless Lucide icon button for the top toolbar with an optional status dot badge.
pub fn toolbar_icon_button(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    active: bool,
    enabled: bool,
    badge: Option<Color32>,
    p: &Palette,
) -> egui::Response {
    square_icon_button(
        ui,
        &IconButtonSpec {
            icon,
            label,
            size: Vec2::splat(26.0),
            icon_size: 14.0,
            radius: 7,
            enabled,
            tone: IconButtonTone::Standard { active },
            badge,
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
            badge: None,
        },
        p,
    )
}

/// Compact accent-tinted Lucide icon button matching [`icon_button`]'s footprint,
/// used for primary inline actions like `+ Request` and per-card `Send`.
pub fn accent_icon_button(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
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
            tone: IconButtonTone::Accent,
            badge: None,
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
            icon_size: 12.0,
            radius: 5,
            enabled: ui.is_enabled(),
            tone: IconButtonTone::Danger,
            badge: None,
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

/// A small non-interactive rounded badge with a distinct accessible label (useful when
/// narrow headers display a shortened text like `@token` while keeping `Cached as @token`).
pub fn pill_accessible(
    ui: &mut egui::Ui,
    text: impl Into<WidgetText>,
    accessible_label: &str,
    fg: Color32,
    bg: Color32,
) -> egui::Response {
    let text: WidgetText = text.into();
    pill_with_sense(ui, text.text(), accessible_label, fg, bg, Sense::hover())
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

/// A small clickable rounded badge with a distinct accessible label (useful when
/// narrow headers display a shortened text like `JS` while keeping `get-token.http.js`).
pub fn clickable_pill_accessible(
    ui: &mut egui::Ui,
    text: impl Into<WidgetText>,
    accessible_label: &str,
    fg: Color32,
    bg: Color32,
) -> egui::Response {
    let text: WidgetText = text.into();
    pill_with_sense(ui, text.text(), accessible_label, fg, bg, Sense::click())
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

struct MonoBadgeStyle {
    font_size: f32,
    min_width: f32,
    pad: Vec2,
    radius: u8,
}

fn mono_badge(
    ui: &mut egui::Ui,
    label: &str,
    color: Color32,
    style: MonoBadgeStyle,
    p: &Palette,
) -> egui::Response {
    let font = FontId::monospace(style.font_size);
    let job = LayoutJob::simple(label.to_owned(), font, color, f32::INFINITY);
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let size = Vec2::new(
        (galley.size().x + style.pad.x).max(style.min_width),
        galley.size().y + style.pad.y,
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let bg = p.pill_bg(color);
    let corner = CornerRadius::same(style.radius);
    ui.painter().rect_filled(rect, corner, bg);
    paint_focus_ring(ui.painter(), rect, corner, &response, p);
    let pos = rect.left_top() + (size - galley.size()) / 2.0;
    ui.painter().galley(pos, galley, color);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    response
}

/// Fixed-width centered monospace HTTP method pill for request cards.
pub fn method_pill(ui: &mut egui::Ui, method: &str, p: &Palette) -> egui::Response {
    let color = super::method_color(method, p);
    mono_badge(
        ui,
        method,
        color,
        MonoBadgeStyle {
            font_size: 11.0,
            min_width: 58.0,
            pad: Vec2::new(14.0, 7.0),
            radius: 6,
        },
        p,
    )
}

/// Fixed-width centered `ERR` pill for malformed request cards.
pub fn error_pill(ui: &mut egui::Ui, p: &Palette) -> egui::Response {
    mono_badge(
        ui,
        "ERR",
        p.danger,
        MonoBadgeStyle {
            font_size: 11.0,
            min_width: 58.0,
            pad: Vec2::new(14.0, 7.0),
            radius: 6,
        },
        p,
    )
}

/// Fixed-width compact monospace HTTP method pill for the sidebar Pinned list.
pub fn compact_method_pill(ui: &mut egui::Ui, method: Option<&str>, p: &Palette) -> egui::Response {
    let (label, color) = match method {
        Some(method) => (method, super::method_color(method, p)),
        None => ("ERR", p.danger),
    };
    mono_badge(
        ui,
        label,
        color,
        MonoBadgeStyle {
            font_size: 10.0,
            min_width: 50.0,
            pad: Vec2::new(8.0, 5.0),
            radius: 5,
        },
        p,
    )
}

// Labeled icon buttons & toggles -----------------------------------------

/// Exact rendered footprint of [`labeled_icon_button`] / [`accent_labeled_icon_button`]
/// so replacement states (like a sending spinner) avoid horizontal layout jank.
pub fn labeled_icon_button_size(ui: &egui::Ui, icon: &str, label: &str) -> Vec2 {
    let icon_font = crate::icons::font(ui.ctx(), 13.5);
    let label_font = FontId::proportional(12.0);
    let icon_size = text_size(ui, icon, &icon_font);
    let label_size = text_size(ui, label, &label_font);
    Vec2::new(20.0 + icon_size.x + 5.0 + label_size.x, 26.0)
}

#[derive(Clone, Copy)]
enum LabeledButtonTone {
    Standard { active: bool },
    Accent,
}

/// Pill-shaped Lucide icon and text button with a generous click target.
pub fn labeled_icon_button(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    active: bool,
    enabled: bool,
    p: &Palette,
) -> egui::Response {
    labeled_icon_button_impl(
        ui,
        icon,
        label,
        label,
        LabeledButtonTone::Standard { active },
        enabled,
        p,
    )
}

/// Pill-shaped Lucide icon and text button with a distinct accessible label (useful when
/// narrow toolbars display a shortened text like `3` while keeping `Cached (3)` for accessibility).
pub fn labeled_icon_button_accessible(
    ui: &mut egui::Ui,
    icon: &str,
    display_text: &str,
    accessible_label: &str,
    active: bool,
    enabled: bool,
    p: &Palette,
) -> egui::Response {
    labeled_icon_button_impl(
        ui,
        icon,
        display_text,
        accessible_label,
        LabeledButtonTone::Standard { active },
        enabled,
        p,
    )
}

/// Accent-tinted variant of [`labeled_icon_button`] for primary inline actions.
pub fn accent_labeled_icon_button(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    enabled: bool,
    p: &Palette,
) -> egui::Response {
    labeled_icon_button_impl(
        ui,
        icon,
        label,
        label,
        LabeledButtonTone::Accent,
        enabled,
        p,
    )
}

/// Accent-tinted variant of [`labeled_icon_button_accessible`] for truncated primary action labels.
pub fn accent_labeled_icon_button_accessible(
    ui: &mut egui::Ui,
    icon: &str,
    display_text: &str,
    accessible_label: &str,
    enabled: bool,
    p: &Palette,
) -> egui::Response {
    labeled_icon_button_impl(
        ui,
        icon,
        display_text,
        accessible_label,
        LabeledButtonTone::Accent,
        enabled,
        p,
    )
}

fn labeled_icon_button_impl(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    accessible_label: &str,
    tone: LabeledButtonTone,
    enabled: bool,
    p: &Palette,
) -> egui::Response {
    let (active, accent) = match tone {
        LabeledButtonTone::Standard { active } => (active, false),
        LabeledButtonTone::Accent => (false, true),
    };
    let icon_font = crate::icons::font(ui.ctx(), 13.5);
    let label_font = FontId::proportional(12.0);
    let icon_galley = galley(ui, icon, &icon_font, Color32::PLACEHOLDER);
    let label_galley = galley(ui, label, &label_font, Color32::PLACEHOLDER);
    let icon_size = icon_galley.size();
    let label_size = label_galley.size();
    let gap = 5.0;
    let size = Vec2::new(20.0 + icon_size.x + gap + label_size.x, 26.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let pressed = response.is_pointer_button_down_on();

    let bg = if !enabled {
        p.tint(p.weak, if p.dark { 10 } else { 8 })
    } else if accent {
        if pressed {
            p.accent
        } else if response.hovered() {
            p.hover_tint(p.accent)
        } else {
            p.active_tint(p.accent)
        }
    } else if active {
        if pressed {
            p.widget_active
        } else if response.hovered() {
            p.hover_tint(p.accent)
        } else {
            p.pill_bg(p.accent)
        }
    } else if pressed {
        p.widget_active
    } else if response.hovered() {
        p.widget_hover
    } else {
        p.widget
    };
    ui.painter().rect_filled(rect, CornerRadius::same(13), bg);
    paint_focus_ring(ui.painter(), rect, CornerRadius::same(13), &response, p);

    let fg = if !enabled {
        p.tint(p.weak, 95)
    } else if accent && pressed {
        p.on_accent
    } else if active || accent {
        p.accent
    } else if response.hovered() {
        p.text
    } else {
        p.weak
    };
    let content_width = icon_size.x + gap + label_size.x;
    let mut x = rect.center().x - content_width / 2.0;
    let center_y = rect.center().y;
    ui.painter()
        .galley(egui::pos2(x, center_y - icon_size.y / 2.0), icon_galley, fg);
    x += icon_size.x + gap;
    ui.painter().galley(
        egui::pos2(x, center_y - label_size.y / 2.0),
        label_galley,
        fg,
    );

    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, accessible_label));
    response
}

/// Subtle borderless icon + text action button used in card section headers (`+ Header`, `+ Body`).
pub fn ghost_action_button(
    ui: &mut egui::Ui,
    icon: &str,
    text: &str,
    accessible_label: &str,
    p: &Palette,
) -> egui::Response {
    let icon_font = crate::icons::font(ui.ctx(), 11.5);
    let text_font = FontId::proportional(11.5);
    let icon_galley = galley(ui, icon, &icon_font, Color32::PLACEHOLDER);
    let text_galley = galley(ui, text, &text_font, Color32::PLACEHOLDER);
    let icon_size = icon_galley.size();
    let label_size = text_galley.size();
    let pad = Vec2::new(6.0, 3.0);
    let gap = 4.0;
    let size = Vec2::new(
        pad.x * 2.0 + icon_size.x + gap + label_size.x,
        icon_size.y.max(label_size.y) + pad.y * 2.0,
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());

    let bg = if response.is_pointer_button_down_on() {
        p.widget_active
    } else if response.hovered() {
        p.surface_hover()
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(5), bg);
    }
    paint_focus_ring(ui.painter(), rect, CornerRadius::same(5), &response, p);

    let fg = if response.hovered() { p.text } else { p.weak };
    let cy = rect.center().y;
    ui.painter().galley(
        egui::pos2(rect.left() + pad.x, cy - icon_size.y / 2.0),
        icon_galley,
        fg,
    );
    ui.painter().galley(
        egui::pos2(
            rect.left() + pad.x + icon_size.x + gap,
            cy - label_size.y / 2.0,
        ),
        text_galley,
        fg,
    );

    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), accessible_label)
    });
    response
}

const SEGMENTED_PAD: Vec2 = Vec2::new(7.0, 2.0);
const SEGMENTED_CONTENT_GAP: f32 = 4.0;
const SEGMENTED_INNER_PAD: f32 = 2.0;
const SEGMENTED_TRACK_GAP: f32 = 2.0;

struct SegmentLayout {
    icon: std::sync::Arc<egui::Galley>,
    text: std::sync::Arc<egui::Galley>,
    size: Vec2,
}

fn segmented_toggle_layout(
    ui: &egui::Ui,
    first: (&str, &str),
    second: (&str, &str),
) -> (SegmentLayout, SegmentLayout, Vec2) {
    let icon_font = crate::icons::font(ui.ctx(), 11.5);
    let text_font = FontId::proportional(11.5);
    let layout_seg = |icon: &str, label: &str| {
        let icon = galley(ui, icon, &icon_font, Color32::PLACEHOLDER);
        let text = galley(ui, label, &text_font, Color32::PLACEHOLDER);
        let size = Vec2::new(
            SEGMENTED_PAD.x * 2.0 + icon.size().x + SEGMENTED_CONTENT_GAP + text.size().x,
            icon.size().y.max(text.size().y) + SEGMENTED_PAD.y * 2.0,
        );
        SegmentLayout { icon, text, size }
    };
    let seg1 = layout_seg(first.0, first.1);
    let seg2 = layout_seg(second.0, second.1);
    let total = Vec2::new(
        seg1.size.x + seg2.size.x + SEGMENTED_TRACK_GAP + SEGMENTED_INNER_PAD * 2.0,
        seg1.size.y.max(seg2.size.y) + SEGMENTED_INNER_PAD * 2.0,
    );
    (seg1, seg2, total)
}

/// Measure the rendered footprint of [`segmented_toggle`] without allocating space.
pub fn segmented_toggle_size(ui: &egui::Ui, first: (&str, &str), second: (&str, &str)) -> Vec2 {
    segmented_toggle_layout(ui, first, second).2
}

/// Compact two-option segmented pill toggle (e.g. `Cards | Raw`) that allocates its exact
/// intrinsic width so it aligns cleanly inside `right_to_left` panel headers.
pub fn segmented_toggle(
    ui: &mut egui::Ui,
    first: (&str, &str, bool),
    second: (&str, &str, bool),
    p: &Palette,
) -> (egui::Response, egui::Response) {
    let (seg1, seg2, total) = segmented_toggle_layout(ui, (first.0, first.1), (second.0, second.1));

    let (track_rect, _) = ui.allocate_exact_size(total, Sense::hover());
    ui.painter().rect(
        track_rect,
        CornerRadius::same(7),
        p.panel,
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );

    let r1_rect = egui::Rect::from_min_size(
        track_rect.left_top() + Vec2::splat(SEGMENTED_INNER_PAD),
        Vec2::new(seg1.size.x, total.y - SEGMENTED_INNER_PAD * 2.0),
    );
    let r2_rect = egui::Rect::from_min_size(
        egui::pos2(r1_rect.right() + SEGMENTED_TRACK_GAP, r1_rect.top()),
        Vec2::new(seg2.size.x, total.y - SEGMENTED_INNER_PAD * 2.0),
    );
    let resp1 = paint_segment(ui, r1_rect, seg1.icon, seg1.text, first.1, first.2, p);
    let resp2 = paint_segment(ui, r2_rect, seg2.icon, seg2.text, second.1, second.2, p);
    (resp1, resp2)
}

fn paint_segment(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    icon_galley: std::sync::Arc<egui::Galley>,
    text_galley: std::sync::Arc<egui::Galley>,
    label: &str,
    selected: bool,
    p: &Palette,
) -> egui::Response {
    let id = ui.make_persistent_id(("segmented_btn", label));
    let response = ui.interact(rect, id, Sense::click());

    let bg = if selected {
        p.tint(p.accent, if p.dark { 42 } else { 26 })
    } else if response.hovered() {
        p.tint(p.text, if p.dark { 16 } else { 10 })
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(5), bg);
    }
    paint_focus_ring(ui.painter(), rect, CornerRadius::same(5), &response, p);

    let fg = if selected {
        p.accent
    } else if response.hovered() {
        p.text
    } else {
        p.weak
    };
    let gap = 4.0;
    let icon_size = icon_galley.size();
    let text_size = text_galley.size();
    let content_w = icon_size.x + gap + text_size.x;
    let start_x = rect.center().x - content_w / 2.0;
    let cy = rect.center().y;
    ui.painter()
        .galley(egui::pos2(start_x, cy - icon_size.y / 2.0), icon_galley, fg);
    ui.painter().galley(
        egui::pos2(start_x + icon_size.x + gap, cy - text_size.y / 2.0),
        text_galley,
        fg,
    );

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

/// Shared recessed inline filter bar (`🔍 [query...] [badge?] [×]`) used across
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
        .inner_margin(egui::Margin::symmetric(6, 3))
        .show(ui, |ui| {
            if let Some(width) = config.width {
                ui.set_width((width - 14.0).max(94.0));
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.label(
                    crate::icons::rich(ui.ctx(), crate::icons::SEARCH)
                        .size(12.5)
                        .color(if focused { p.accent } else { p.weak }),
                );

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

/// Column widths for two-column key-value tables shared by Request Headers and Response Headers.
#[derive(Clone, Copy, Debug)]
pub struct KvTableColumns {
    pub inner_width: f32,
    pub left_width: f32,
    pub right_width: f32,
    pub sep_width: f32,
    pub action_width: f32,
}

impl KvTableColumns {
    /// Compute column widths for a framed two-column table with a 1 px divider and trailing action slot.
    pub fn compute(
        available_width: f32,
        item_gap: f32,
        min_left: f32,
        min_right: f32,
        action_width: f32,
    ) -> Self {
        let min_total = (min_left + min_right + action_width + 40.0).max(180.0);
        let total_w = available_width.max(min_total);
        let inner_width = (total_w - 2.0 - 16.0).max(min_left + min_right + 10.0);
        let sep_width = 1.0;
        let fixed_w = sep_width + action_width + item_gap * 3.0;
        let left_width = (inner_width * 0.34)
            .clamp(min_left, 240.0)
            .min((inner_width - fixed_w - min_right).max(min_right));
        let right_width = (inner_width - fixed_w - left_width).max(min_right);
        Self {
            inner_width,
            left_width,
            right_width,
            sep_width,
            action_width,
        }
    }
}

/// Shared two-column key-value table header bar (`LEFT | RIGHT`) with a crisp vertical divider
/// and optional trailing action column reservation.
pub fn kv_table_header(
    ui: &mut egui::Ui,
    left_label: &str,
    right_label: &str,
    cols: KvTableColumns,
    p: &Palette,
) {
    table_header_frame(p).show(ui, |ui| {
        ui.set_min_width(cols.inner_width);
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(cols.left_width, 16.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_width(cols.left_width);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(left_label)
                                .small()
                                .strong()
                                .color(p.weak),
                        )
                        .truncate(),
                    );
                },
            );
            let (sep_rect, _) =
                ui.allocate_exact_size(Vec2::new(cols.sep_width, 14.0), Sense::hover());
            ui.painter().vline(
                sep_rect.center().x,
                sep_rect.y_range(),
                Stroke::new(1.0, p.border),
            );
            ui.allocate_ui_with_layout(
                Vec2::new(cols.right_width, 16.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_width(cols.right_width);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(right_label)
                                .small()
                                .strong()
                                .color(p.weak),
                        )
                        .truncate(),
                    );
                },
            );
            if cols.action_width > 0.0 {
                ui.allocate_exact_size(Vec2::new(cols.action_width, 16.0), Sense::hover());
            }
        });
    });
}

/// Centered subtle empty state with optional framed Lucide icon badge, primary message,
/// wrapped secondary hint, and optional small action button. Returns `true` if clicked.
pub fn empty_state(
    ui: &mut egui::Ui,
    icon: Option<&str>,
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
        if let Some(icon) = icon {
            let badge_size = Vec2::splat(38.0);
            let (badge_rect, _) = ui.allocate_exact_size(badge_size, Sense::hover());
            ui.painter().rect(
                badge_rect,
                CornerRadius::same(10),
                p.adaptive_tint(p.accent, 24, 16),
                Stroke::new(1.0, p.adaptive_tint(p.accent, 58, 42)),
                egui::StrokeKind::Inside,
            );
            let icon_font = crate::icons::font(ui.ctx(), 17.5);
            let icon_galley = galley(ui, icon, &icon_font, p.accent);
            ui.painter().galley(
                badge_rect.center() - icon_galley.size() / 2.0,
                icon_galley,
                p.accent,
            );
            ui.add_space(10.0);
        }
        ui.add(egui::Label::new(egui::RichText::new(title).strong().color(p.text)).wrap());
        if let Some(sub) = subtitle {
            ui.add_space(4.0);
            let sub_max = (max_w - 20.0).clamp(100.0, 260.0);
            ui.allocate_ui_with_layout(
                Vec2::new(sub_max, 0.0),
                egui::Layout::top_down(egui::Align::Center),
                |ui| {
                    ui.set_max_width(sub_max);
                    ui.add(egui::Label::new(egui::RichText::new(sub).small().color(p.weak)).wrap());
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

/// A small, quiet uppercase section header, e.g. `EXPLORER`.
pub fn section(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let p = Palette::of(ui.ctx());
    ui.label(
        egui::RichText::new(text.to_ascii_uppercase())
            .small()
            .strong()
            .color(p.weak),
    )
}

/// Build a single-line truncated [`LayoutJob`] where characters at sorted 0-based char indices
/// in `matched_indices` are highlighted with `highlight_color` and a subtle tint background.
pub fn highlighted_layout_job(
    text: &str,
    matched_indices: &[usize],
    font: FontId,
    base_color: Color32,
    highlight_color: Color32,
    highlight_bg: Color32,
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
        background: highlight_bg,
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

/// Compact monospace keyboard shortcut chip (e.g. `Esc`, `↑↓`, `Tab`) for modals and footers.
pub fn kbd_chip(ui: &mut egui::Ui, label: &str, p: &Palette) -> egui::Response {
    let font = FontId::monospace(10.0);
    let g = galley(ui, label, &font, p.weak);
    let pad = Vec2::new(5.0, 2.0);
    let size = g.size() + pad * 2.0;
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(4),
        p.subtle_pill_bg(),
        Stroke::new(1.0, p.tint(p.border, if p.dark { 170 } else { 200 })),
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(rect.left_top() + pad, g, p.weak);
    response
}
