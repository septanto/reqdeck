use super::{Palette, galley, paint_focus_ring, text_size};
use eframe::egui::{self, Color32, CornerRadius, FontId, Sense, Vec2, WidgetText, text::LayoutJob};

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
