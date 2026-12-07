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
    inline_input_frame_state(p, focused, false)
}

/// Recessed single-line input frame with optional validation error border (`p.danger`).
pub fn inline_input_frame_state(p: &Palette, focused: bool, invalid: bool) -> egui::Frame {
    let stroke_color = if invalid {
        p.danger
    } else if focused {
        p.accent
    } else {
        p.border
    };
    egui::Frame::new()
        .fill(p.text_edit)
        .corner_radius(6)
        .inner_margin(Margin::symmetric(7, 2))
        .stroke(Stroke::new(1.0, stroke_color))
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

/// Consistent modal title typography used across all Posterman modal dialogs.
pub fn modal_header(ui: &mut egui::Ui, title: &str, danger: bool, p: &Palette) {
    ui.label(
        egui::RichText::new(title)
            .size(15.0)
            .strong()
            .color(if danger { p.danger } else { p.text }),
    );
    ui.add_space(4.0);
}

/// Primary shortcut modifier label for the current platform (`Cmd` on macOS, `Ctrl` elsewhere).
pub const fn command_key_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    }
}

/// Format a primary shortcut hint such as `Ctrl+P` (or `Cmd+P` on macOS).
pub fn shortcut_label(key: &str) -> String {
    format!("{}+{key}", command_key_name())
}

/// Paint a crisp keyboard focus ring inside `rect` when `response.has_focus()`.
pub fn paint_focus_ring(
    painter: &egui::Painter,
    rect: egui::Rect,
    corner_radius: CornerRadius,
    response: &egui::Response,
    p: &Palette,
) {
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            corner_radius,
            Stroke::new(1.5, p.accent),
            egui::StrokeKind::Inside,
        );
    }
}

/// Floating popover menu frame used by toolbar dropdown menus.
pub fn dropdown_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.window)
        .corner_radius(10)
        .inner_margin(Margin::same(6))
        .stroke(Stroke::new(1.0, p.border))
        .shadow(Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(if p.dark { 150 } else { 70 }),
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

/// Measure the rendered size of [`pill`] for a given string without allocating space.
pub fn pill_size(ui: &egui::Ui, text: &str) -> Vec2 {
    let font = FontId::proportional(11.0);
    text_size(ui, text, &font) + Vec2::new(16.0, 7.0)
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
    if sense.senses_click() {
        let p = Palette::of(ui.ctx());
        paint_focus_ring(ui.painter(), rect, CornerRadius::same(8), &response, &p);
    }
    let widget_type = if sense.senses_click() {
        egui::WidgetType::Button
    } else {
        egui::WidgetType::Label
    };
    response.widget_info(|| egui::WidgetInfo::labeled(widget_type, ui.is_enabled(), &label));
    response
}

/// Toolbar chip showing the open workspace.
///
/// Paints `icon name …/parent/path ⌄`: the folder name is always visible while
/// the dimmed parent path elides from the left, so the directories nearest to
/// the workspace survive when the path is long. Hovering shows the full path;
/// clicking is left to the caller (the app opens a small actions menu).
pub fn workspace_chip(
    ui: &mut egui::Ui,
    root: Option<&Path>,
    open: bool,
    p: &Palette,
) -> egui::Response {
    let icon_font = crate::icons::font(ui.ctx(), 13.0);
    let chevron_font = crate::icons::font(ui.ctx(), 11.0);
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
                "Click for workspace actions".to_owned(),
            )
        }
        None => (
            crate::icons::FOLDER_PLUS,
            "Open workspace…".to_owned(),
            None,
            "No workspace open".to_owned(),
            format!("Click to open a workspace folder ({})", shortcut_label("O")),
        ),
    };
    let icon_color = if has_workspace { p.accent } else { p.weak };
    let name_color = if has_workspace { p.text } else { p.weak };

    let pad_x = 8.0;
    let gap = 6.0;
    let icon_galley = galley(ui, icon, &icon_font, icon_color);
    let icon_size = icon_galley.size();
    let chevron_galley = has_workspace.then(|| {
        galley(
            ui,
            crate::icons::CHEVRON_DOWN,
            &chevron_font,
            Color32::PLACEHOLDER,
        )
    });
    let trailing_w = chevron_galley.as_ref().map_or(0.0, |g| 4.0 + g.size().x);
    // Keep the chip compact on wide windows; the remainder is for the toolbar.
    let available = ui.available_width().clamp(0.0, 360.0);
    let content = (available - 2.0 * pad_x - icon_size.x - gap - trailing_w).max(0.0);

    let show_name = content >= 18.0;
    let name_galley =
        show_name.then(|| galley_truncated(ui, &name, content.min(180.0), &name_font, name_color));
    let name_size = name_galley.as_ref().map(|g| g.size());
    let parent_budget = name_size.map_or(0.0, |ns| (content - ns.x - gap).max(0.0));
    let parent_galley = parent.filter(|_| parent_budget > 40.0).map(|parent| {
        let elided = elide_left(ui, &parent, parent_budget, &parent_font);
        galley(ui, &elided, &parent_font, p.weak)
    });
    let parent_size = parent_galley.as_ref().map(|g| g.size());

    let size = Vec2::new(
        2.0 * pad_x
            + icon_size.x
            + name_size.map_or(0.0, |ns| gap + ns.x)
            + parent_size.map_or(0.0, |size| gap + size.x)
            + trailing_w,
        26.0,
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());

    let (bg, stroke) = if open {
        (
            p.tint(p.accent, if p.dark { 34 } else { 22 }),
            Stroke::new(1.0, p.tint(p.accent, if p.dark { 120 } else { 100 })),
        )
    } else if response.hovered() {
        (
            p.tint(p.accent, if p.dark { 28 } else { 18 }),
            Stroke::new(1.0, p.border),
        )
    } else {
        (
            p.tint(p.weak, if p.dark { 18 } else { 14 }),
            Stroke::new(1.0, p.tint(p.border, if p.dark { 140 } else { 180 })),
        )
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(7),
        bg,
        stroke,
        egui::StrokeKind::Inside,
    );
    paint_focus_ring(painter, rect, CornerRadius::same(7), &response, p);

    let mut x = rect.left() + pad_x;
    let center_y = rect.center().y;
    painter.galley(
        egui::pos2(x, center_y - icon_size.y / 2.0),
        icon_galley,
        icon_color,
    );
    x += icon_size.x;

    if let Some(name_galley) = name_galley {
        x += gap;
        let ns = name_galley.size();
        painter.galley(
            egui::pos2(x, center_y - ns.y / 2.0),
            name_galley,
            name_color,
        );
        x += ns.x;
    }

    if let Some(parent_galley) = parent_galley {
        x += gap;
        let ps = parent_galley.size();
        painter.galley(egui::pos2(x, center_y - ps.y / 2.0), parent_galley, p.weak);
        x += ps.x;
    }

    if let Some(chevron_galley) = chevron_galley {
        x += 4.0;
        let chevron_color = if open {
            p.accent
        } else if response.hovered() {
            p.text
        } else {
            p.weak
        };
        painter.galley(
            egui::pos2(x, center_y - chevron_galley.size().y / 2.0),
            chevron_galley,
            chevron_color,
        );
    }

    let response = response.on_hover_ui(|ui| {
        ui.add(egui::Label::new(egui::RichText::new(&full).monospace()));
        ui.label(egui::RichText::new(&hint).small().color(p.weak));
    });
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &full)
    });
    response
}

/// Branded main-menu dropdown trigger (`[■ Posterman ⌄]`) aligned to the 26px toolbar grid.
/// When `compact` is true (narrow windows), collapses to `[■ ⌄]` while keeping the same role/label.
pub fn toolbar_brand_menu_button(
    ui: &mut egui::Ui,
    open: bool,
    compact: bool,
    p: &Palette,
) -> egui::Response {
    let icon_font = crate::icons::font(ui.ctx(), 9.5);
    let title_font = FontId::proportional(13.5);
    let chevron_font = crate::icons::font(ui.ctx(), 11.5);

    let mark_size = 16.0;
    let title_galley = (!compact).then(|| galley(ui, "Posterman", &title_font, p.text));
    let chevron_galley = galley(
        ui,
        crate::icons::CHEVRON_DOWN,
        &chevron_font,
        Color32::PLACEHOLDER,
    );
    let chevron_size = chevron_galley.size();
    let pad_x = 7.0;
    let gap_title = 7.0;
    let gap_chevron = 4.0;

    let width = pad_x * 2.0
        + mark_size
        + title_galley
            .as_ref()
            .map_or(0.0, |g| gap_title + g.size().x)
        + gap_chevron
        + chevron_size.x;
    let size = Vec2::new(width, 26.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());

    let (bg, stroke) = if open {
        (
            p.tint(p.accent, if p.dark { 36 } else { 24 }),
            Stroke::new(1.0, p.tint(p.accent, if p.dark { 120 } else { 100 })),
        )
    } else if response.is_pointer_button_down_on() {
        (p.widget_active, Stroke::NONE)
    } else if response.hovered() {
        (
            p.tint(p.text, if p.dark { 18 } else { 12 }),
            Stroke::new(1.0, p.tint(p.border, if p.dark { 180 } else { 200 })),
        )
    } else {
        (Color32::TRANSPARENT, Stroke::NONE)
    };
    let painter = ui.painter();
    if bg != Color32::TRANSPARENT || stroke != Stroke::NONE {
        painter.rect(
            rect,
            CornerRadius::same(7),
            bg,
            stroke,
            egui::StrokeKind::Inside,
        );
    }
    paint_focus_ring(painter, rect, CornerRadius::same(7), &response, p);

    let mut x = rect.left() + pad_x;
    let cy = rect.center().y;

    // Accent brand badge with crisp paper-plane icon inside.
    let mark_rect =
        egui::Rect::from_min_size(egui::pos2(x, cy - mark_size / 2.0), Vec2::splat(mark_size));
    painter.rect_filled(mark_rect, CornerRadius::same(5), p.accent);
    let mark_galley = galley(ui, crate::icons::SEND, &icon_font, p.on_accent);
    painter.galley(
        mark_rect.center() - mark_galley.size() / 2.0,
        mark_galley,
        p.on_accent,
    );
    x += mark_size;

    if let Some(title_galley) = title_galley {
        x += gap_title;
        let ts = title_galley.size();
        painter.galley(egui::pos2(x, cy - ts.y / 2.0), title_galley, p.text);
        x += ts.x;
    }
    x += gap_chevron;

    let chevron_color = if open {
        p.accent
    } else if response.hovered() {
        p.text
    } else {
        p.weak
    };
    painter.galley(
        egui::pos2(x, cy - chevron_size.y / 2.0),
        chevron_galley,
        chevron_color,
    );

    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), "Main menu")
    });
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
    let size = Vec2::splat(26.0);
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
        ui.painter().rect_filled(rect, CornerRadius::same(7), bg);
    }
    paint_focus_ring(ui.painter(), rect, CornerRadius::same(7), &response, p);

    let fg = if !enabled {
        p.tint(p.weak, 95)
    } else if active {
        p.accent
    } else if response.hovered() || badge.is_some() {
        p.text
    } else {
        p.weak
    };
    let icon_font = crate::icons::font(ui.ctx(), 14.0);
    let icon_galley = galley(ui, icon, &icon_font, fg);
    let pos = rect.center() - icon_galley.size() / 2.0;
    ui.painter().galley(pos, icon_galley, fg);

    if enabled && let Some(badge_color) = badge {
        let dot_center = egui::pos2(rect.right() - 5.5, rect.top() + 5.5);
        ui.painter().circle_filled(dot_center, 3.0, badge_color);
    }

    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    response
}

/// Sleek recessed quick-find trigger pill (`[🔍 Find…   Ctrl+P]`) for the top toolbar.
/// Collapses to a 26×26 icon button when `compact` is true so narrow windows never overflow.
pub fn toolbar_search_button(
    ui: &mut egui::Ui,
    enabled: bool,
    compact: bool,
    p: &Palette,
) -> egui::Response {
    if compact {
        return toolbar_icon_button(ui, crate::icons::SEARCH, "Find…", false, enabled, None, p);
    }
    let icon_font = crate::icons::font(ui.ctx(), 12.5);
    let label_font = FontId::proportional(12.0);
    let key_font = FontId::monospace(10.0);

    let size = Vec2::new(146.0, 26.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);

    let (bg, border) = if !enabled {
        (
            p.tint(p.text_edit, if p.dark { 140 } else { 180 }),
            p.tint(p.border, 120),
        )
    } else if response.is_pointer_button_down_on() {
        (p.widget_active, p.accent)
    } else if response.hovered() {
        (p.widget_hover, p.tint(p.text, if p.dark { 70 } else { 60 }))
    } else {
        (p.text_edit, p.border)
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(7),
        bg,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    paint_focus_ring(painter, rect, CornerRadius::same(7), &response, p);

    let cy = rect.center().y;
    let icon_color = if !enabled {
        p.tint(p.weak, 95)
    } else if response.hovered() {
        p.text
    } else {
        p.weak
    };
    let icon_galley = galley(ui, crate::icons::SEARCH, &icon_font, icon_color);
    let icon_w = icon_galley.size().x;
    painter.galley(
        egui::pos2(rect.left() + 8.0, cy - icon_galley.size().y / 2.0),
        icon_galley,
        icon_color,
    );

    let text_color = if !enabled {
        p.tint(p.weak, 95)
    } else if response.hovered() {
        p.text
    } else {
        p.weak
    };
    let label_galley = galley(ui, "Find…", &label_font, text_color);
    painter.galley(
        egui::pos2(
            rect.left() + 8.0 + icon_w + 6.0,
            cy - label_galley.size().y / 2.0,
        ),
        label_galley,
        text_color,
    );

    // Subtle right-aligned shortcut keycap.
    let key_color = if enabled { p.weak } else { p.tint(p.weak, 90) };
    let key_text = shortcut_label("P");
    let key_galley = galley(ui, &key_text, &key_font, key_color);
    let key_pad = Vec2::new(5.0, 2.0);
    let key_size = key_galley.size() + key_pad * 2.0;
    let key_rect = egui::Rect::from_min_size(
        egui::pos2(rect.right() - 5.0 - key_size.x, cy - key_size.y / 2.0),
        key_size,
    );
    painter.rect_filled(
        key_rect,
        CornerRadius::same(4),
        p.tint(p.weak, if p.dark { 22 } else { 18 }),
    );
    painter.galley(key_rect.left_top() + key_pad, key_galley, key_color);

    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, "Find…"));
    response
}

/// Sleek environment dropdown trigger pill (`[🔑 env ⌄]`) with semantic `ComboBox` role.
pub fn toolbar_env_button(
    ui: &mut egui::Ui,
    label: &str,
    has_env: bool,
    open: bool,
    compact: bool,
    p: &Palette,
) -> egui::Response {
    let icon_font = crate::icons::font(ui.ctx(), 12.5);
    let text_font = FontId::proportional(12.0);
    let chevron_font = crate::icons::font(ui.ctx(), 11.0);

    let icon_color = if has_env {
        p.success
    } else if open {
        p.accent
    } else {
        p.weak
    };
    let icon_galley = galley(ui, crate::icons::FILE_KEY, &icon_font, icon_color);
    let icon_size = icon_galley.size();
    let max_label_w = if compact { 68.0 } else { 118.0 };
    let text_galley = if has_env {
        galley_truncated(ui, label, max_label_w, &text_font, Color32::PLACEHOLDER)
    } else {
        galley(ui, "No env", &text_font, Color32::PLACEHOLDER)
    };
    let text_size_val = text_galley.size();
    let chevron_galley = galley(
        ui,
        crate::icons::CHEVRON_DOWN,
        &chevron_font,
        Color32::PLACEHOLDER,
    );
    let chevron_size = chevron_galley.size();

    let pad_x = 8.0;
    let gap = 5.0;
    let min_w = if compact { 64.0 } else { 88.0 };
    let width =
        (pad_x * 2.0 + icon_size.x + gap + text_size_val.x + gap + chevron_size.x).max(min_w);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 26.0), Sense::click());

    let (bg, stroke) = if open {
        (
            p.tint(p.accent, if p.dark { 34 } else { 22 }),
            Stroke::new(1.0, p.accent),
        )
    } else if response.hovered() {
        (
            p.widget_hover,
            Stroke::new(1.0, p.tint(p.text, if p.dark { 70 } else { 60 })),
        )
    } else if has_env {
        (
            p.tint(p.success, if p.dark { 22 } else { 16 }),
            Stroke::new(1.0, p.tint(p.success, if p.dark { 85 } else { 75 })),
        )
    } else {
        (p.widget, Stroke::new(1.0, p.border))
    };

    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(7),
        bg,
        stroke,
        egui::StrokeKind::Inside,
    );
    paint_focus_ring(painter, rect, CornerRadius::same(7), &response, p);

    let cy = rect.center().y;
    painter.galley(
        egui::pos2(rect.left() + pad_x, cy - icon_size.y / 2.0),
        icon_galley,
        icon_color,
    );

    let text_color = if has_env || open || response.hovered() {
        p.text
    } else {
        p.weak
    };
    painter.galley(
        egui::pos2(
            rect.left() + pad_x + icon_size.x + gap,
            cy - text_size_val.y / 2.0,
        ),
        text_galley,
        text_color,
    );

    let chevron_color = if open {
        p.accent
    } else if response.hovered() {
        p.text
    } else {
        p.weak
    };
    painter.galley(
        egui::pos2(
            rect.right() - pad_x - chevron_size.x,
            cy - chevron_size.y / 2.0,
        ),
        chevron_galley,
        chevron_color,
    );

    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, ui.is_enabled(), "Environment")
    });
    response
}

/// Primary accent-filled Send button (`[➤ Send]`) aligned to the 26px toolbar grid.
pub fn toolbar_send_button(ui: &mut egui::Ui, enabled: bool, p: &Palette) -> egui::Response {
    let icon_font = crate::icons::font(ui.ctx(), 12.5);
    let label_font = FontId::proportional(12.5);
    let fg = if enabled {
        p.on_accent
    } else {
        p.tint(p.on_accent, 140)
    };
    let icon_galley = galley(ui, crate::icons::SEND, &icon_font, fg);
    let label_galley = galley(ui, "Send", &label_font, fg);
    let icon_size = icon_galley.size();
    let label_size = label_galley.size();

    let pad_x = 11.0;
    let gap = 5.0;
    let size = Vec2::new(pad_x * 2.0 + icon_size.x + gap + label_size.x, 26.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);

    let bg = if !enabled {
        p.tint(p.accent, if p.dark { 55 } else { 65 })
    } else {
        p.accent
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(7), bg);
    if enabled {
        if response.is_pointer_button_down_on() {
            painter.rect_filled(rect, CornerRadius::same(7), Color32::from_black_alpha(32));
        } else if response.hovered() {
            let hover_tint = if p.dark {
                Color32::from_white_alpha(26)
            } else {
                Color32::from_black_alpha(18)
            };
            painter.rect_filled(rect, CornerRadius::same(7), hover_tint);
        }
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            CornerRadius::same(7),
            Stroke::new(1.5, p.text),
            egui::StrokeKind::Inside,
        );
    }

    let content_w = icon_size.x + gap + label_size.x;
    let start_x = rect.center().x - content_w / 2.0;
    let cy = rect.center().y;
    painter.galley(egui::pos2(start_x, cy - icon_size.y / 2.0), icon_galley, fg);
    painter.galley(
        egui::pos2(start_x + icon_size.x + gap, cy - label_size.y / 2.0),
        label_galley,
        fg,
    );

    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, "Send"));
    response
}

/// Quiet uppercase section label inside a dropdown menu.
pub fn dropdown_section(ui: &mut egui::Ui, title: &str, p: &Palette) {
    let width = ui.available_width().max(160.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 20.0), Sense::hover());
    let font = FontId::proportional(10.0);
    let text = title.to_ascii_uppercase();
    let label_galley = galley(ui, &text, &font, p.weak);
    ui.painter().galley(
        egui::pos2(
            rect.left() + 8.0,
            rect.center().y - label_galley.size().y / 2.0 + 1.0,
        ),
        label_galley,
        p.weak,
    );
}

/// Crisp horizontal divider inside a dropdown menu with subtle vertical breathing room.
pub fn dropdown_divider(ui: &mut egui::Ui, p: &Palette) {
    let width = ui.available_width().max(0.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 9.0), Sense::hover());
    ui.painter().hline(
        (rect.left() + 4.0)..=(rect.right() - 4.0),
        rect.center().y,
        Stroke::new(1.0, p.border),
    );
}

/// Full-width modern dropdown menu row with leading Lucide icon, label, optional
/// status dot, and optional right-aligned keyboard shortcut hint.
pub fn dropdown_item(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    shortcut: Option<&str>,
    enabled: bool,
    dot: Option<Color32>,
    p: &Palette,
) -> egui::Response {
    let width = ui.available_width().max(180.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 28.0), sense);

    let bg = if !enabled {
        Color32::TRANSPARENT
    } else if response.is_pointer_button_down_on() {
        p.widget_active
    } else if response.hovered() {
        p.tint(p.text, if p.dark { 18 } else { 12 })
    } else {
        Color32::TRANSPARENT
    };
    let painter = ui.painter();
    if bg != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::same(6), bg);
    }
    paint_focus_ring(painter, rect, CornerRadius::same(6), &response, p);

    let cy = rect.center().y;
    let icon_color = if !enabled {
        p.tint(p.weak, 95)
    } else if response.hovered() {
        p.accent
    } else {
        p.weak
    };
    let icon_font = crate::icons::font(ui.ctx(), 13.5);
    let icon_galley = galley(ui, icon, &icon_font, icon_color);
    let icon_slot_center_x = rect.left() + 8.0 + 8.0;
    painter.galley(
        egui::pos2(
            icon_slot_center_x - icon_galley.size().x / 2.0,
            cy - icon_galley.size().y / 2.0,
        ),
        icon_galley,
        icon_color,
    );

    let text_color = if enabled { p.text } else { p.tint(p.weak, 105) };
    let label_font = FontId::proportional(12.5);
    let label_galley = galley(ui, label, &label_font, text_color);
    let label_x = rect.left() + 32.0;
    let label_w = label_galley.size().x;
    painter.galley(
        egui::pos2(label_x, cy - label_galley.size().y / 2.0),
        label_galley,
        text_color,
    );

    if enabled && let Some(dot_color) = dot {
        painter.circle_filled(egui::pos2(label_x + label_w + 8.0, cy), 3.0, dot_color);
    }

    if let Some(shortcut) = shortcut {
        let key_font = FontId::monospace(10.5);
        let key_color = if enabled { p.weak } else { p.tint(p.weak, 90) };
        let key_galley = galley(ui, shortcut, &key_font, key_color);
        let pad = Vec2::new(5.0, 2.0);
        let key_size = key_galley.size() + pad * 2.0;
        let key_rect = egui::Rect::from_min_size(
            egui::pos2(rect.right() - 8.0 - key_size.x, cy - key_size.y / 2.0),
            key_size,
        );
        painter.rect_filled(
            key_rect,
            CornerRadius::same(4),
            p.tint(p.weak, if p.dark { 20 } else { 16 }),
        );
        painter.galley(key_rect.left_top() + pad, key_galley, key_color);
    }

    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    response
}

/// Full-width selectable dropdown menu row with optional icon and trailing checkmark when selected.
pub fn dropdown_check_item(
    ui: &mut egui::Ui,
    icon: Option<&str>,
    icon_color: Option<Color32>,
    label: &str,
    selected: bool,
    p: &Palette,
) -> egui::Response {
    let width = ui.available_width().max(170.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::click());

    let bg = if selected {
        p.tint(p.accent, if p.dark { 34 } else { 22 })
    } else if response.is_pointer_button_down_on() {
        p.widget_active
    } else if response.hovered() {
        p.tint(p.text, if p.dark { 18 } else { 12 })
    } else {
        Color32::TRANSPARENT
    };
    let painter = ui.painter();
    if bg != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::same(6), bg);
    }
    paint_focus_ring(painter, rect, CornerRadius::same(6), &response, p);

    let cy = rect.center().y;
    let label_x = if let Some(icon) = icon {
        let fg = icon_color.unwrap_or(if selected { p.accent } else { p.weak });
        let icon_font = crate::icons::font(ui.ctx(), 13.0);
        let icon_galley = galley(ui, icon, &icon_font, fg);
        let center_x = rect.left() + 16.0;
        painter.galley(
            egui::pos2(
                center_x - icon_galley.size().x / 2.0,
                cy - icon_galley.size().y / 2.0,
            ),
            icon_galley,
            fg,
        );
        rect.left() + 32.0
    } else {
        rect.left() + 10.0
    };

    let check_space = 24.0;
    let max_label_w = (rect.right() - check_space - label_x).max(20.0);
    let label_font = FontId::proportional(12.5);
    let text_color = if selected { p.accent } else { p.text };
    let label_galley = galley_truncated(ui, label, max_label_w, &label_font, text_color);
    painter.galley(
        egui::pos2(label_x, cy - label_galley.size().y / 2.0),
        label_galley,
        text_color,
    );

    if selected {
        let check_font = crate::icons::font(ui.ctx(), 13.0);
        let check_galley = galley(ui, crate::icons::CHECK, &check_font, p.accent);
        painter.galley(
            egui::pos2(
                rect.right() - 8.0 - check_galley.size().x,
                cy - check_galley.size().y / 2.0,
            ),
            check_galley,
            p.accent,
        );
    }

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

/// Lay out single-line `text` truncated with an ellipsis to fit within `max_width`.
pub(crate) fn galley_truncated(
    ui: &egui::Ui,
    text: &str,
    max_width: f32,
    font: &FontId,
    color: Color32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font.clone(), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_width.max(0.0));
    ui.ctx().fonts_mut(|fonts| fonts.layout_job(job))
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
    paint_focus_ring(ui.painter(), rect, CornerRadius::same(6), &response, p);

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
    paint_focus_ring(ui.painter(), rect, CornerRadius::same(6), &response, p);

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

/// Exact rendered footprint of [`labeled_icon_button`] / [`accent_labeled_icon_button`]
/// so replacement states (like a sending spinner) avoid horizontal layout jank.
pub fn labeled_icon_button_size(ui: &egui::Ui, icon: &str, label: &str) -> Vec2 {
    let icon_font = crate::icons::font(ui.ctx(), 13.5);
    let label_font = FontId::proportional(12.0);
    let icon_size = text_size(ui, icon, &icon_font);
    let label_size = text_size(ui, label, &label_font);
    Vec2::new(20.0 + icon_size.x + 5.0 + label_size.x, 26.0)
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
    labeled_icon_button_impl(ui, icon, label, label, active, false, enabled, p)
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
        active,
        false,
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
    labeled_icon_button_impl(ui, icon, label, label, false, true, enabled, p)
}

#[allow(clippy::too_many_arguments)]
fn labeled_icon_button_impl(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    accessible_label: &str,
    active: bool,
    accent: bool,
    enabled: bool,
    p: &Palette,
) -> egui::Response {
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

    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, accessible_label)
    });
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
    paint_focus_ring(ui.painter(), rect, CornerRadius::same(5), &response, p);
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
        p.tint(p.text, if p.dark { 20 } else { 14 })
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
    let icon_font = crate::icons::font(ui.ctx(), 11.5);
    let text_font = FontId::proportional(11.5);
    let pad = Vec2::new(7.0, 2.0);
    let seg_gap = 4.0;

    let layout_seg = |icon: &str, label: &str| {
        let icon_galley = galley(ui, icon, &icon_font, Color32::PLACEHOLDER);
        let text_galley = galley(ui, label, &text_font, Color32::PLACEHOLDER);
        let size = Vec2::new(
            pad.x * 2.0 + icon_galley.size().x + seg_gap + text_galley.size().x,
            icon_galley.size().y.max(text_galley.size().y) + pad.y * 2.0,
        );
        (icon_galley, text_galley, size)
    };
    let (icon1, text1, s1) = layout_seg(first.0, first.1);
    let (icon2, text2, s2) = layout_seg(second.0, second.1);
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
    let resp1 = paint_segment(ui, r1_rect, icon1, text1, first.1, first.2, p);
    let resp2 = paint_segment(ui, r2_rect, icon2, text2, second.1, second.2, p);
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
    let parts: Vec<String> = path
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let start_min = usize::from(parts.len() > 1);
    for start in start_min..parts.len() {
        let candidate = format!("…/{}", parts[start..].join("/"));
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
        1 | 3 => p.accent,
        2 => p.success,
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
    paint_focus_ring(ui.painter(), rect, CornerRadius::same(5), &response, p);
    let pos = rect.left_top() + (size - galley.size()) / 2.0;
    ui.painter().galley(pos, galley, color);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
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
    paint_focus_ring(ui.painter(), rect, CornerRadius::same(6), &response, p);
    let pos = rect.left_top() + (size - galley.size()) / 2.0;
    ui.painter().galley(pos, galley, color);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elide_left_keeps_nearest_rightmost_directories() {
        let ctx = egui::Context::default();
        let path = Path::new("/home/developer/projects/posterman");
        let font = FontId::proportional(13.0);
        let mut elided = String::new();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let full_w = text_size(ui, &path.display().to_string(), &font).x;
            let short_w = text_size(ui, "…/projects/posterman", &font).x + 2.0;
            assert!(short_w < full_w);
            elided = elide_left(ui, path, short_w, &font);
        })
        .textures_delta
        .clear();
        assert_eq!(elided, "…/projects/posterman");
    }

    #[test]
    fn status_color_treats_1xx_as_informational_not_danger() {
        for dark in [true, false] {
            let p = Palette::new(dark);
            assert_eq!(status_color(101, &p), p.accent);
            assert_eq!(status_color(200, &p), p.success);
            assert_eq!(status_color(302, &p), p.accent);
            assert_eq!(status_color(404, &p), p.warning);
            assert_eq!(status_color(500, &p), p.danger);
        }
    }
}
