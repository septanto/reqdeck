use super::Palette;
use eframe::egui::{self, Color32, CornerRadius, Margin, Sense, Stroke, Vec2};

fn solid(fill: Color32) -> egui::Frame {
    egui::Frame::new().fill(fill)
}

pub fn toolbar_frame(p: &Palette) -> egui::Frame {
    solid(p.toolbar).inner_margin(Margin {
        left: 12,
        right: 12,
        top: 10,
        bottom: 9,
    })
}

pub fn sidebar_frame(p: &Palette) -> egui::Frame {
    solid(p.panel).inner_margin(Margin::same(12))
}

pub fn response_frame(p: &Palette) -> egui::Frame {
    solid(p.panel).inner_margin(Margin::same(16))
}

pub fn status_frame(p: &Palette) -> egui::Frame {
    solid(p.toolbar).inner_margin(Margin::symmetric(12, 5))
}

/// The editor panel has no padding of its own, so the Raw code editor can run edge to edge.
pub fn editor_frame(p: &Palette) -> egui::Frame {
    solid(p.bg)
}

/// Horizontal padding shared by the editor header and Cards view.
pub const EDITOR_PAD_X: i8 = 16;

/// Inner padding for a request card whose background and border are painted via
/// [`paint_card_surface`].
pub fn card_container_frame(expanded: bool) -> egui::Frame {
    egui::Frame::new().inner_margin(if expanded {
        Margin::same(16)
    } else {
        Margin::symmetric(12, 8)
    })
}

/// Paint a request card: rounded `p.panel` fill with an accent border when active.
pub fn paint_card_surface(
    painter: &egui::Painter,
    bg_idx: egui::layers::ShapeIdx,
    rect: egui::Rect,
    active: bool,
    hovered: bool,
    p: &Palette,
) {
    let stroke_color = if active {
        p.accent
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
}

/// Inner padding for the file preamble card whose background and hover border are painted via
/// [`paint_preamble_surface`].
pub fn preamble_container_frame() -> egui::Frame {
    egui::Frame::new().inner_margin(Margin::symmetric(12, 7))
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
        .inner_margin(Margin::same(12))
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

/// Padding for each row of a name and value table, laid out with [`super::KvColumns`].
pub fn kv_row_frame() -> egui::Frame {
    egui::Frame::new().inner_margin(Margin {
        left: 12,
        right: 4,
        top: 4,
        bottom: 4,
    })
}

/// Crisp 1px horizontal divider spanning the current available width.
pub fn hairline(ui: &mut egui::Ui, p: &Palette) {
    let width = ui.available_width().max(0.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, Stroke::new(1.0, p.border));
}

/// Horizontal padding between the response card and its text.
const RESPONSE_PAD_X: i8 = 14;

/// Frame for the response output area: a bordered, recessed card, or no chrome at all when
/// `flat` (the response sits below the request and spans the full window width).
/// Pairs with [`response_content_frame`] inside its [`egui::ScrollArea`] so
/// content has full card padding while scrollbars sit flush with the card edge.
pub fn response_card_frame(p: &Palette, flat: bool) -> egui::Frame {
    if flat {
        // Let the scroll bar sit in the panel padding while the text lines up with the header.
        return egui::Frame::new().outer_margin(Margin::symmetric(-RESPONSE_PAD_X, 0));
    }
    egui::Frame::new()
        .fill(p.text_edit)
        .corner_radius(8)
        .inner_margin(Margin::same(2))
        .stroke(Stroke::new(1.0, p.border))
}

/// Inner content padding inside the response card's [`egui::ScrollArea`].
pub fn response_content_frame() -> egui::Frame {
    egui::Frame::new().inner_margin(Margin::symmetric(RESPONSE_PAD_X, 12))
}

fn modal_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.window)
        .corner_radius(12)
        .inner_margin(Margin::same(18))
        .stroke(Stroke::new(1.0, p.border))
        .shadow(p.modal_shadow())
}

/// Consistent modal title typography used across all ReqDeck modal dialogs.
fn modal_header(ui: &mut egui::Ui, title: &str, danger: bool, p: &Palette) {
    ui.label(
        egui::RichText::new(title)
            .size(15.0)
            .strong()
            .color(if danger { p.danger } else { p.text }),
    );
    ui.add_space(4.0);
}

/// Render a consistently framed and titled ReqDeck modal dialog, returning whether
/// the user dismissed it via backdrop click, window close, or an unconsumed Escape key.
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
    let modal = egui::Modal::new(egui::Id::unique(id))
        .frame(modal_frame(&p))
        .show(ctx, |ui| {
            let width = max_width.min((ctx.content_rect().width() - 40.0).max(min_width));
            ui.set_width(width);
            modal_header(ui, title, danger, &p);
            content(ui, &p)
        });
    let should_close = modal.should_close()
        || ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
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
        .corner_radius(8)
        .inner_margin(Margin::same(6))
        .stroke(Stroke::new(1.0, p.border))
        .shadow(p.popup_shadow())
}

/// Paint a full-width rounded sidebar row background for its hover and active states.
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
}

fn sidebar_row_bg_color(active: bool, hovered: bool, p: &Palette) -> Color32 {
    if active {
        p.active_tint(p.accent)
    } else if hovered {
        p.hover_bg()
    } else {
        Color32::TRANSPARENT
    }
}
