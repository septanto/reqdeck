use super::Palette;
use eframe::egui::{self, Color32, CornerRadius, Margin, Sense, Shadow, Stroke, Vec2};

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

/// Outer bordered container for two-column key-value tables (request headers, response headers).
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

/// Render a consistently framed and titled Posterman modal dialog, returning whether
/// the user dismissed it via backdrop click / window close.
pub fn show_modal<R>(
    ctx: &egui::Context,
    id: impl std::hash::Hash + std::fmt::Debug,
    max_width: f32,
    min_width: f32,
    title: &str,
    danger: bool,
    content: impl FnOnce(&mut egui::Ui, &Palette) -> R,
) -> (egui::ModalResponse<R>, bool) {
    let p = Palette::of(ctx);
    let modal = egui::Modal::new(egui::Id::new(id))
        .frame(modal_frame(&p))
        .show(ctx, |ui| {
            let width = max_width.min((ctx.content_rect().width() - 40.0).max(min_width));
            ui.set_width(width);
            modal_header(ui, title, danger, &p);
            content(ui, &p)
        });
    let should_close = modal.should_close();
    (modal, should_close)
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

/// Paint a full-width rounded sidebar row background with hover state and an optional
/// active accent highlight + left accent bar.
pub fn paint_sidebar_row_bg(
    painter: &egui::Painter,
    rect: egui::Rect,
    active: bool,
    hovered: bool,
    p: &Palette,
) {
    let bg = sidebar_row_bg_color(active, hovered, p);
    if bg != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::same(6), bg);
    }
    if active {
        paint_sidebar_active_bar(painter, rect, p);
    }
}

/// Variant of [`paint_sidebar_row_bg`] that paints the row background into a pre-allocated
/// [`egui::layers::ShapeIdx`] behind already-laid-out child widgets (e.g. Pinned rows).
pub fn paint_sidebar_row_bg_at(
    painter: &egui::Painter,
    bg_idx: egui::layers::ShapeIdx,
    rect: egui::Rect,
    active: bool,
    hovered: bool,
    p: &Palette,
) {
    let bg = sidebar_row_bg_color(active, hovered, p);
    if bg != Color32::TRANSPARENT {
        painter.set(
            bg_idx,
            egui::Shape::rect_filled(rect, CornerRadius::same(6), bg),
        );
    }
    if active {
        paint_sidebar_active_bar(painter, rect, p);
    }
}

fn sidebar_row_bg_color(active: bool, hovered: bool, p: &Palette) -> Color32 {
    if active {
        p.tint(p.accent, if p.dark { 34 } else { 22 })
    } else if hovered {
        p.tint(p.text, if p.dark { 14 } else { 10 })
    } else {
        Color32::TRANSPARENT
    }
}

fn paint_sidebar_active_bar(painter: &egui::Painter, rect: egui::Rect, p: &Palette) {
    let bar = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 1.0, rect.top() + 4.0),
        egui::pos2(rect.left() + 3.5, rect.bottom() - 4.0),
    );
    painter.rect_filled(bar, CornerRadius::same(2), p.accent);
}
