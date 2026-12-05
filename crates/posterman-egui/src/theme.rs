//! Posterman's visual design system.
//!
//! Everything that defines how the app looks lives here: the dark and light
//! palettes, the egui [`Visuals`] they produce, panel/modal frames, and small
//! styled-widget helpers (buttons, pills, section headers, status dots) that
//! the rest of the UI composes. Behavior-neutral: labels and ids used by the
//! click-through tests are preserved by the callers.

use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, FontId, Margin, Sense, Shadow, Stroke, Vec2, Visuals,
    WidgetText, style::WidgetVisuals, text::LayoutJob,
};
use std::path::Path;

/// `0xrrggbb` palette literal helper.
const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb(
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    )
}

/// The full Posterman color palette for one mode.
#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    /// Central (editor/response) background.
    pub bg: Color32,
    /// Side panels and popups.
    pub panel: Color32,
    /// Toolbar and status bar.
    pub toolbar: Color32,
    /// Modal windows.
    pub window: Color32,
    /// Interactive widgets at rest.
    pub widget: Color32,
    pub widget_hover: Color32,
    pub widget_active: Color32,
    pub border: Color32,
    pub text: Color32,
    pub weak: Color32,
    pub accent: Color32,
    /// Text color on top of an accent/danger fill.
    pub on_accent: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub faint: Color32,
    /// Text edit (editor, fields) background.
    pub text_edit: Color32,
}

impl Palette {
    pub fn of(ctx: &egui::Context) -> Self {
        Self::new(ctx.theme() == egui::Theme::Dark)
    }

    pub fn new(dark: bool) -> Self {
        if dark {
            Self {
                dark: true,
                bg: rgb(0x0e1018),
                panel: rgb(0x13161f),
                toolbar: rgb(0x171a24),
                window: rgb(0x1a1e2a),
                widget: rgb(0x1f2331),
                widget_hover: rgb(0x292e40),
                widget_active: rgb(0x31374d),
                border: rgb(0x2c3142),
                text: rgb(0xe0e4ee),
                weak: rgb(0x8b92a2),
                accent: rgb(0x8b7cf6),
                on_accent: rgb(0x141028),
                success: rgb(0x34c77b),
                warning: rgb(0xf5b142),
                danger: rgb(0xf87171),
                faint: rgb(0x1c202c),
                text_edit: rgb(0x0b0d13),
            }
        } else {
            Self {
                dark: false,
                bg: rgb(0xf7f8fc),
                panel: rgb(0xf0f2f7),
                toolbar: rgb(0xeaedf4),
                window: rgb(0xffffff),
                widget: rgb(0xffffff),
                widget_hover: rgb(0xf3f5fa),
                widget_active: rgb(0xebeff8),
                border: rgb(0xd6dbe6),
                text: rgb(0x1e2330),
                weak: rgb(0x7a8293),
                accent: rgb(0x635bff),
                on_accent: rgb(0xffffff),
                success: rgb(0x168c54),
                warning: rgb(0xc87c14),
                danger: rgb(0xe03e3e),
                faint: rgb(0xe9ecf3),
                text_edit: rgb(0xffffff),
            }
        }
    }

    /// A translucent tint of `color`, for pill backgrounds and selection.
    pub fn tint(&self, color: Color32, alpha: u8) -> Color32 {
        let [red, green, blue, _] = color.to_array();
        Color32::from_rgba_unmultiplied(red, green, blue, alpha)
    }
}

/// Install the Posterman style for one mode. Re-run when toggling themes.
pub fn apply(ctx: &egui::Context, dark: bool) {
    let theme = if dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_theme(theme);
    let palette = Palette::new(dark);
    let mut style = egui::Style {
        visuals: visuals(&palette),
        ..egui::Style::default()
    };
    style.text_styles = [
        (egui::TextStyle::Heading, FontId::proportional(18.0)),
        (egui::TextStyle::Body, FontId::proportional(13.5)),
        (egui::TextStyle::Button, FontId::proportional(13.5)),
        (egui::TextStyle::Monospace, FontId::monospace(13.5)),
        (egui::TextStyle::Small, FontId::proportional(11.0)),
    ]
    .into();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.window_margin = Margin::same(14);
    style.spacing.menu_margin = Margin::same(10);
    style.spacing.indent = 18.0;
    style.spacing.interact_size.y = 22.0;
    ctx.set_style_of(theme, style);
}

fn visuals(p: &Palette) -> Visuals {
    let mut v = if p.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.panel_fill = p.panel;
    v.window_fill = p.window;
    v.faint_bg_color = p.faint;
    v.extreme_bg_color = p.text_edit;
    v.text_edit_bg_color = Some(p.text_edit);
    v.code_bg_color = p.faint;
    v.hyperlink_color = p.accent;
    v.error_fg_color = p.danger;
    v.warn_fg_color = p.warning;
    v.weak_text_color = Some(p.weak);
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(10);
    v.window_shadow = Shadow {
        offset: [0, 12],
        blur: 40,
        spread: 0,
        color: Color32::from_black_alpha(if p.dark { 190 } else { 90 }),
    };
    v.popup_shadow = Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if p.dark { 150 } else { 70 }),
    };
    v.interact_cursor = Some(CursorIcon::PointingHand);
    v.disabled_alpha = 0.45;
    v.window_highlight_topmost = false;

    let widget = |bg: Color32, weak_bg: Color32, stroke: Color32, fg: Color32| WidgetVisuals {
        bg_fill: bg,
        weak_bg_fill: weak_bg,
        bg_stroke: Stroke::new(1.0, stroke),
        corner_radius: CornerRadius::same(7),
        fg_stroke: Stroke::new(1.0, fg),
        expansion: 0.0,
    };
    v.widgets.noninteractive = widget(p.window, Color32::TRANSPARENT, p.border, p.text);
    v.widgets.inactive = widget(p.widget, p.widget, p.border, p.text);
    v.widgets.hovered = widget(p.widget_hover, p.widget_hover, p.border, p.text);
    v.widgets.active = widget(p.widget_active, p.widget_active, p.accent, p.accent);
    v.widgets.open = widget(p.widget_hover, p.widget_hover, p.accent, p.text);
    v.selection.bg_fill = p.tint(p.accent, 64);
    v.selection.stroke = Stroke::new(1.0, p.accent);
    v
}

// Frames -----------------------------------------------------------------

fn solid(fill: Color32) -> egui::Frame {
    egui::Frame::new().fill(fill)
}

pub fn toolbar_frame(p: &Palette) -> egui::Frame {
    solid(p.toolbar).inner_margin(Margin::symmetric(12, 7))
}

pub fn panel_frame(p: &Palette) -> egui::Frame {
    solid(p.panel).inner_margin(Margin::symmetric(10, 9))
}

pub fn status_frame(p: &Palette) -> egui::Frame {
    solid(p.toolbar).inner_margin(Margin::symmetric(12, 5))
}

pub fn editor_frame(p: &Palette) -> egui::Frame {
    solid(p.bg).inner_margin(Margin::symmetric(10, 8))
}

/// Inner padding for a request card container whose background, border, and active
/// left accent bar are painted via [`paint_card_surface`].
pub fn card_container_frame() -> egui::Frame {
    egui::Frame::new().inner_margin(Margin {
        left: 13,
        right: 10,
        top: 6,
        bottom: 6,
    })
}

/// Paint the modern Explorer-aligned surface for a request card: rounded `p.panel` fill,
/// subtle hover/active border, and the signature left accent indicator bar when active.
pub fn paint_card_surface(
    painter: &egui::Painter,
    bg_idx: egui::layers::ShapeIdx,
    rect: egui::Rect,
    active: bool,
    hovered: bool,
    p: &Palette,
) {
    let stroke_color = if active {
        p.tint(p.accent, if p.dark { 135 } else { 125 })
    } else if hovered {
        p.tint(p.text, if p.dark { 58 } else { 48 })
    } else {
        p.border
    };
    painter.set(
        bg_idx,
        egui::epaint::RectShape::new(
            rect,
            CornerRadius::same(8),
            p.panel,
            Stroke::new(1.0, stroke_color),
            egui::StrokeKind::Inside,
        ),
    );
    if active {
        let bar = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 2.0, rect.top() + 7.0),
            egui::pos2(rect.left() + 4.5, rect.bottom() - 7.0),
        );
        painter.rect_filled(bar, CornerRadius::same(2), p.accent);
    }
}

/// Inner padding for the file preamble card whose background and hover border are painted via
/// [`paint_preamble_surface`].
pub fn preamble_container_frame() -> egui::Frame {
    egui::Frame::new().inner_margin(Margin::symmetric(12, 6))
}

/// Paint the surface for the file preamble card with subtle hover border brightening.
pub fn paint_preamble_surface(
    painter: &egui::Painter,
    bg_idx: egui::layers::ShapeIdx,
    rect: egui::Rect,
    hovered: bool,
    p: &Palette,
) {
    let stroke_color = if hovered {
        p.tint(p.text, if p.dark { 55 } else { 45 })
    } else {
        p.border
    };
    painter.set(
        bg_idx,
        egui::epaint::RectShape::new(
            rect,
            CornerRadius::same(8),
            p.faint,
            Stroke::new(1.0, stroke_color),
            egui::StrokeKind::Inside,
        ),
    );
}

/// Recessed bordered container for standalone text fields inside Cards view
/// (request body, preamble variables, malformed fallback), highlighting with the
/// accent color while focused (matching the Explorer filter bar).
pub fn card_field_frame_focused(p: &Palette, focused: bool) -> egui::Frame {
    egui::Frame::new()
        .fill(p.text_edit)
        .corner_radius(6)
        .inner_margin(Margin::symmetric(8, 5))
        .stroke(Stroke::new(1.0, if focused { p.accent } else { p.border }))
}

/// Recessed single-line input frame (URL bar, search/filter bar) matching the Explorer
/// filter input's height, radius, and focus highlight.
pub fn inline_input_frame(p: &Palette, focused: bool) -> egui::Frame {
    egui::Frame::new()
        .fill(p.text_edit)
        .corner_radius(6)
        .inner_margin(Margin::symmetric(7, 2))
        .stroke(Stroke::new(1.0, if focused { p.accent } else { p.border }))
}

/// Outer bordered container for the two-column Headers table inside an expanded request card.
pub fn card_table_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.text_edit)
        .corner_radius(6)
        .inner_margin(Margin::same(0))
        .stroke(Stroke::new(1.0, p.border))
}

/// Column header bar inside [`card_table_frame`].
pub fn table_header_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.faint)
        .corner_radius(CornerRadius {
            nw: 5,
            ne: 5,
            sw: 0,
            se: 0,
        })
        .inner_margin(Margin::symmetric(8, 4))
}

/// Compact padding for each row inside [`card_table_frame`].
pub fn table_row_frame() -> egui::Frame {
    egui::Frame::new().inner_margin(Margin::symmetric(8, 3))
}

/// Crisp 1px horizontal divider spanning the current available width.
pub fn hairline(ui: &mut egui::Ui, p: &Palette) {
    let width = ui.available_width().max(0.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, Stroke::new(1.0, p.border));
}

/// Crisp 1px vertical divider between compact icon button groups.
pub fn vertical_hairline(ui: &mut egui::Ui, height: f32, p: &Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(5.0, height), Sense::hover());
    ui.painter()
        .vline(rect.center().x, rect.y_range(), Stroke::new(1.0, p.border));
}

/// Outer bordered, recessed card frame for the response output area.
/// Pairs with [`response_content_frame`] inside its [`egui::ScrollArea`] so
/// content has full card padding while scrollbars sit flush with the card edge.
pub fn response_card_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.text_edit)
        .corner_radius(8)
        .inner_margin(Margin::same(2))
        .stroke(Stroke::new(1.0, p.border))
}

/// Inner content padding inside the response card's [`egui::ScrollArea`].
pub fn response_content_frame() -> egui::Frame {
    egui::Frame::new().inner_margin(Margin::symmetric(10, 8))
}

pub fn modal_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.window)
        .corner_radius(12)
        .inner_margin(Margin::same(18))
        .stroke(Stroke::new(1.0, p.border))
        .shadow(Shadow {
            offset: [0, 12],
            blur: 40,
            spread: 0,
            color: Color32::from_black_alpha(if p.dark { 190 } else { 90 }),
        })
}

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

// Small custom widgets ----------------------------------------------------

/// A small non-interactive rounded badge, e.g. `200 OK` or `Modified`.
pub fn pill(
    ui: &mut egui::Ui,
    text: impl Into<WidgetText>,
    fg: Color32,
    bg: Color32,
) -> egui::Response {
    pill_with_sense(ui, text, fg, bg, Sense::hover())
}

/// A small clickable rounded badge used inside clickable card headers.
pub fn clickable_pill(
    ui: &mut egui::Ui,
    text: impl Into<WidgetText>,
    fg: Color32,
    bg: Color32,
) -> egui::Response {
    pill_with_sense(ui, text, fg, bg, Sense::click())
}

fn pill_with_sense(
    ui: &mut egui::Ui,
    text: impl Into<WidgetText>,
    fg: Color32,
    bg: Color32,
    sense: Sense,
) -> egui::Response {
    let text: WidgetText = text.into();
    let label = text.text().to_owned();
    let font = FontId::proportional(11.0);
    let job = LayoutJob::simple(label.clone(), font, fg, f32::INFINITY);
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let size = galley.size() + Vec2::new(16.0, 7.0);
    let (rect, response) = ui.allocate_exact_size(size, sense);
    ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
    let pos = rect.left_top() + Vec2::new(8.0, (size.y - galley.size().y) / 2.0);
    ui.painter().galley(pos, galley, fg);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Label, ui.is_enabled(), &label)
    });
    response
}

/// Toolbar chip showing the open workspace.
///
/// Paints `icon name …/parent/path`: the folder name is always visible while
/// the dimmed parent path elides from the left, so the directories nearest to
/// the workspace survive when the path is long. Hovering shows the full path;
/// clicking is left to the caller (the app opens a small actions menu).
pub fn workspace_chip(ui: &mut egui::Ui, root: Option<&Path>, p: &Palette) -> egui::Response {
    let icon_font = crate::icons::font(ui.ctx(), 13.0);
    let name_font = FontId::proportional(12.5);
    let parent_font = FontId::proportional(11.5);

    let has_workspace = root.is_some();
    let (icon, name, parent, full, hint) = match root {
        Some(root) => {
            let name = root
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| root.display().to_string());
            let parent = root
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(Path::to_path_buf);
            (
                crate::icons::FOLDER,
                name,
                parent,
                root.display().to_string(),
                "Click for workspace actions",
            )
        }
        None => (
            crate::icons::FOLDER_PLUS,
            "Open workspace…".to_owned(),
            None,
            "No workspace open".to_owned(),
            "Click to open a workspace folder (Ctrl+O)",
        ),
    };
    let icon_color = if has_workspace { p.accent } else { p.weak };
    let name_color = if has_workspace { p.text } else { p.weak };

    let pad = Vec2::new(7.0, 4.0);
    let gap = 6.0;
    let icon_size = text_size(ui, icon, &icon_font);
    // Keep the chip compact on wide windows; the remainder is for the toolbar.
    let available = ui.available_width().clamp(0.0, 430.0);
    let content = (available - 2.0 * pad.x - icon_size.x - gap).max(0.0);

    let name = truncate_end(ui, &name, content.min(190.0), &name_font);
    let name_size = text_size(ui, &name, &name_font);
    let parent_budget = (content - name_size.x - gap).max(0.0);
    let parent = parent
        .filter(|_| parent_budget > 40.0)
        .map(|parent| elide_left(ui, &parent, parent_budget, &parent_font));
    let parent_size = parent
        .as_ref()
        .map(|parent| text_size(ui, parent, &parent_font));

    let size = Vec2::new(
        2.0 * pad.x
            + icon_size.x
            + gap
            + name_size.x
            + parent_size.map_or(0.0, |size| gap + size.x),
        icon_size.y.max(name_size.y) + 2.0 * pad.y,
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());

    let bg = if response.hovered() {
        p.tint(p.accent, if p.dark { 36 } else { 24 })
    } else {
        p.tint(p.weak, if p.dark { 16 } else { 12 })
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(7), bg);

    let mut x = rect.left() + pad.x;
    let center_y = rect.center().y;
    let icon_galley = galley(ui, icon, &icon_font, icon_color);
    painter.galley(
        egui::pos2(x, center_y - icon_galley.size().y / 2.0),
        icon_galley,
        icon_color,
    );
    x += icon_size.x + gap;

    let name_galley = galley(ui, &name, &name_font, name_color);
    painter.galley(
        egui::pos2(x, center_y - name_galley.size().y / 2.0),
        name_galley,
        name_color,
    );
    x += name_size.x;

    if let Some(parent) = &parent {
        x += gap;
        let parent_galley = galley(ui, parent, &parent_font, p.weak);
        painter.galley(
            egui::pos2(x, center_y - parent_galley.size().y / 2.0),
            parent_galley,
            p.weak,
        );
    }

    let response = response.on_hover_ui(|ui| {
        ui.add(egui::Label::new(egui::RichText::new(&full).monospace()));
        ui.label(egui::RichText::new(hint).small().color(p.weak));
    });
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, ui.is_enabled(), &full));
    response
}

fn galley(
    ui: &egui::Ui,
    text: &str,
    font: &FontId,
    color: Color32,
) -> std::sync::Arc<egui::Galley> {
    ui.ctx()
        .fonts_mut(|fonts| fonts.layout_no_wrap(text.to_owned(), font.clone(), color))
}

fn text_size(ui: &egui::Ui, text: &str, font: &FontId) -> Vec2 {
    galley(ui, text, font, Color32::WHITE).size()
}

/// Truncate `text` at a character boundary, appending an ellipsis.
pub(crate) fn truncate_end(ui: &egui::Ui, text: &str, max_width: f32, font: &FontId) -> String {
    if text_size(ui, text, font).x <= max_width {
        return text.to_owned();
    }
    let ellipsis_width = text_size(ui, "…", font).x;
    let mut width = ellipsis_width;
    let mut out = String::new();
    for ch in text.chars() {
        let mut buffer = [0_u8; 4];
        let ch_width = text_size(ui, ch.encode_utf8(&mut buffer), font).x;
        if width + ch_width > max_width {
            break;
        }
        out.push(ch);
        width += ch_width;
    }
    out.push('…');
    out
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
    let size = Vec2::splat(22.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);

    let bg = if !enabled {
        Color32::TRANSPARENT
    } else if active {
        p.tint(p.accent, if p.dark { 42 } else { 28 })
    } else if response.is_pointer_button_down_on() {
        p.widget_active
    } else if response.hovered() {
        p.tint(p.text, if p.dark { 20 } else { 14 })
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
    }

    let fg = if !enabled {
        p.tint(p.weak, 95)
    } else if active {
        p.accent
    } else if response.hovered() {
        p.text
    } else {
        p.weak
    };
    let icon_font = crate::icons::font(ui.ctx(), 13.5);
    let icon_galley = galley(ui, icon, &icon_font, fg);
    let pos = rect.center() - icon_galley.size() / 2.0;
    ui.painter().galley(pos, icon_galley, fg);

    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    response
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
    let size = Vec2::splat(22.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);

    let bg = if !enabled {
        Color32::TRANSPARENT
    } else if response.is_pointer_button_down_on() {
        p.accent
    } else if response.hovered() {
        p.tint(p.accent, if p.dark { 62 } else { 44 })
    } else {
        p.tint(p.accent, if p.dark { 34 } else { 22 })
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
    }

    let fg = if !enabled {
        p.tint(p.weak, 95)
    } else if response.is_pointer_button_down_on() {
        p.on_accent
    } else {
        p.accent
    };
    let icon_font = crate::icons::font(ui.ctx(), 13.5);
    let icon_galley = galley(ui, icon, &icon_font, fg);
    let pos = rect.center() - icon_galley.size() / 2.0;
    ui.painter().galley(pos, icon_galley, fg);

    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    response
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
    labeled_icon_button_impl(ui, icon, label, active, false, enabled, p)
}

/// Accent-tinted variant of [`labeled_icon_button`] for primary inline actions.
pub fn accent_labeled_icon_button(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    enabled: bool,
    p: &Palette,
) -> egui::Response {
    labeled_icon_button_impl(ui, icon, label, false, true, enabled, p)
}

fn labeled_icon_button_impl(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    active: bool,
    accent: bool,
    enabled: bool,
    p: &Palette,
) -> egui::Response {
    let icon_font = crate::icons::font(ui.ctx(), 13.5);
    let label_font = FontId::proportional(12.0);
    let icon_size = text_size(ui, icon, &icon_font);
    let label_size = text_size(ui, label, &label_font);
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
            p.tint(p.accent, if p.dark { 62 } else { 44 })
        } else {
            p.tint(p.accent, if p.dark { 34 } else { 22 })
        }
    } else if active {
        if pressed {
            p.widget_active
        } else if response.hovered() {
            p.tint(p.accent, if p.dark { 62 } else { 44 })
        } else {
            p.tint(p.accent, if p.dark { 42 } else { 28 })
        }
    } else if pressed {
        p.widget_active
    } else if response.hovered() {
        p.widget_hover
    } else {
        p.widget
    };
    ui.painter().rect_filled(rect, CornerRadius::same(13), bg);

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
    let icon_galley = galley(ui, icon, &icon_font, fg);
    ui.painter().galley(
        egui::pos2(x, center_y - icon_galley.size().y / 2.0),
        icon_galley,
        fg,
    );
    x += icon_size.x + gap;
    let label_galley = galley(ui, label, &label_font, fg);
    ui.painter().galley(
        egui::pos2(x, center_y - label_galley.size().y / 2.0),
        label_galley,
        fg,
    );

    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    response
}

/// Compact borderless dismiss/remove Lucide icon button that highlights with `p.danger` on hover.
pub fn danger_icon_button(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    size: Vec2,
    p: &Palette,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(5),
            p.tint(p.danger, if p.dark { 34 } else { 22 }),
        );
    }
    let fg = if hovered { p.danger } else { p.weak };
    let icon_font = crate::icons::font(ui.ctx(), 12.0);
    let icon_galley = galley(ui, icon, &icon_font, fg);
    let pos = rect.center() - icon_galley.size() / 2.0;
    ui.painter().galley(pos, icon_galley, fg);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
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
    let icon_size = text_size(ui, icon, &icon_font);
    let label_size = text_size(ui, text, &text_font);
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
        p.tint(p.text, if p.dark { 20 } else { 14 })
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(5), bg);
    }

    let fg = if response.hovered() { p.text } else { p.weak };
    let cy = rect.center().y;
    let icon_galley = galley(ui, icon, &icon_font, fg);
    ui.painter().galley(
        egui::pos2(rect.left() + pad.x, cy - icon_galley.size().y / 2.0),
        icon_galley,
        fg,
    );
    let text_galley = galley(ui, text, &text_font, fg);
    ui.painter().galley(
        egui::pos2(
            rect.left() + pad.x + icon_size.x + gap,
            cy - text_galley.size().y / 2.0,
        ),
        text_galley,
        fg,
    );

    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), accessible_label)
    });
    response
}

/// Compact two-option segmented pill toggle (e.g. `Cards | Raw`) that allocates its exact
/// intrinsic width so it aligns cleanly inside `right_to_left` panel headers.
pub fn segmented_toggle(
    ui: &mut egui::Ui,
    first: (&str, &str, bool),
    second: (&str, &str, bool),
    p: &Palette,
) -> (egui::Response, egui::Response) {
    let seg_size = |ui: &egui::Ui, icon: &str, label: &str| {
        let icon_font = crate::icons::font(ui.ctx(), 11.5);
        let text_font = FontId::proportional(11.5);
        let icon_size = text_size(ui, icon, &icon_font);
        let label_size = text_size(ui, label, &text_font);
        let pad = Vec2::new(7.0, 2.0);
        let gap = 4.0;
        Vec2::new(
            pad.x * 2.0 + icon_size.x + gap + label_size.x,
            icon_size.y.max(label_size.y) + pad.y * 2.0,
        )
    };
    let s1 = seg_size(ui, first.0, first.1);
    let s2 = seg_size(ui, second.0, second.1);
    let inner_pad = 2.0;
    let gap = 2.0;
    let total = Vec2::new(
        s1.x + s2.x + gap + inner_pad * 2.0,
        s1.y.max(s2.y) + inner_pad * 2.0,
    );

    let (track_rect, _) = ui.allocate_exact_size(total, Sense::hover());
    ui.painter().rect(
        track_rect,
        CornerRadius::same(7),
        p.panel,
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );

    let r1_rect = egui::Rect::from_min_size(
        track_rect.left_top() + Vec2::splat(inner_pad),
        Vec2::new(s1.x, total.y - inner_pad * 2.0),
    );
    let r2_rect = egui::Rect::from_min_size(
        egui::pos2(r1_rect.right() + gap, r1_rect.top()),
        Vec2::new(s2.x, total.y - inner_pad * 2.0),
    );
    let resp1 = paint_segment(ui, r1_rect, first.0, first.1, first.2, p);
    let resp2 = paint_segment(ui, r2_rect, second.0, second.1, second.2, p);
    (resp1, resp2)
}

fn paint_segment(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    icon: &str,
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

    let fg = if selected {
        p.accent
    } else if response.hovered() {
        p.text
    } else {
        p.weak
    };
    let icon_font = crate::icons::font(ui.ctx(), 11.5);
    let text_font = FontId::proportional(11.5);
    let icon_galley = galley(ui, icon, &icon_font, fg);
    let text_galley = galley(ui, label, &text_font, fg);
    let gap = 4.0;
    let content_w = icon_galley.size().x + gap + text_galley.size().x;
    let start_x = rect.center().x - content_w / 2.0;
    let cy = rect.center().y;
    ui.painter().galley(
        egui::pos2(start_x, cy - icon_galley.size().y / 2.0),
        icon_galley.clone(),
        fg,
    );
    ui.painter().galley(
        egui::pos2(
            start_x + icon_galley.size().x + gap,
            cy - text_galley.size().y / 2.0,
        ),
        text_galley,
        fg,
    );

    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            label,
        )
    });
    response
}

/// Explorer-consistent file-type Lucide icon and tint color for a workspace file path.
pub fn file_icon(path: &Path, is_active_env: bool, p: &Palette) -> (&'static str, Color32) {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if ext == "http" {
        (crate::icons::GLOBE, p.accent)
    } else if ext == "env" || file_name == ".env" || file_name.starts_with(".env.") {
        (
            crate::icons::FILE_KEY,
            if is_active_env { p.success } else { p.warning },
        )
    } else if matches!(ext.as_str(), "json" | "yaml" | "yml" | "toml") {
        (crate::icons::FILE_BRACES, p.weak)
    } else if matches!(ext.as_str(), "md" | "txt") {
        (crate::icons::FILE_TEXT, p.weak)
    } else {
        (crate::icons::FILE, p.weak)
    }
}

/// Paint a full-width rounded sidebar row background with hover state and an optional
/// active accent highlight + left accent bar.
pub fn paint_sidebar_row_bg(
    painter: &egui::Painter,
    rect: egui::Rect,
    active: bool,
    hovered: bool,
    p: &Palette,
) {
    let bg = if active {
        p.tint(p.accent, if p.dark { 34 } else { 22 })
    } else if hovered {
        p.tint(p.text, if p.dark { 14 } else { 10 })
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::same(6), bg);
    }
    if active {
        let bar = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 1.0, rect.top() + 4.0),
            egui::pos2(rect.left() + 3.5, rect.bottom() - 4.0),
        );
        painter.rect_filled(bar, CornerRadius::same(2), p.accent);
    }
}

/// Elide `path` from the left, keeping the nearest directories.
///
/// `/home/me/src/posterman` becomes e.g. `…/src/posterman` when space is tight.
fn elide_left(ui: &egui::Ui, path: &Path, max_width: f32, font: &FontId) -> String {
    let full = path.display().to_string();
    if text_size(ui, &full, font).x <= max_width {
        return full;
    }
    for ancestor in path.ancestors().skip(1) {
        let candidate = format!("…{}", ancestor.display());
        if text_size(ui, &candidate, font).x <= max_width {
            return candidate;
        }
    }
    "…".to_owned()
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

/// Color for a response status code class.
pub fn status_color(status: u16, p: &Palette) -> Color32 {
    match status / 100 {
        2 => p.success,
        3 => p.accent,
        4 => p.warning,
        _ => p.danger,
    }
}

/// Color for an HTTP method pill.
pub fn method_color(method: &str, p: &Palette) -> Color32 {
    match method.to_ascii_uppercase().as_str() {
        "GET" => p.success,
        "POST" => p.accent,
        "PUT" | "PATCH" => p.warning,
        "DELETE" => p.danger,
        _ => p.weak,
    }
}

/// Fixed-width centered monospace HTTP method pill for request cards.
pub fn method_pill(ui: &mut egui::Ui, method: &str, p: &Palette) -> egui::Response {
    let color = method_color(method, p);
    fixed_badge(ui, method, color, p)
}

/// Fixed-width centered `ERR` pill for malformed request cards.
pub fn error_pill(ui: &mut egui::Ui, p: &Palette) -> egui::Response {
    fixed_badge(ui, "ERR", p.danger, p)
}

/// Compact monospace HTTP method pill for the sidebar Pinned list.
pub fn compact_method_pill(ui: &mut egui::Ui, method: Option<&str>, p: &Palette) -> egui::Response {
    let (label, color) = match method {
        Some(method) => (method, method_color(method, p)),
        None => ("ERR", p.danger),
    };
    let font = FontId::monospace(10.0);
    let job = LayoutJob::simple(label.to_owned(), font, color, f32::INFINITY);
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let min_width = 36.0_f32;
    let size = Vec2::new(
        (galley.size().x + 10.0).max(min_width),
        galley.size().y + 5.0,
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let bg = p.tint(color, if p.dark { 44 } else { 30 });
    ui.painter().rect_filled(rect, CornerRadius::same(5), bg);
    let pos = rect.left_top() + (size - galley.size()) / 2.0;
    ui.painter().galley(pos, galley, color);
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, ui.is_enabled(), label));
    response
}

fn fixed_badge(ui: &mut egui::Ui, label: &str, color: Color32, p: &Palette) -> egui::Response {
    let font = FontId::monospace(11.0);
    let job = LayoutJob::simple(label.to_owned(), font, color, f32::INFINITY);
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let min_width = 54.0_f32;
    let size = Vec2::new(
        (galley.size().x + 14.0).max(min_width),
        galley.size().y + 7.0,
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let bg = p.tint(color, if p.dark { 44 } else { 30 });
    ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
    let pos = rect.left_top() + (size - galley.size()) / 2.0;
    ui.painter().galley(pos, galley, color);
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, ui.is_enabled(), label));
    response
}
