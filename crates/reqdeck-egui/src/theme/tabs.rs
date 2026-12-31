use super::{CONTROL_HEIGHT, Palette, galley, paint_focus_ring, text_button_size};
use eframe::egui::{self, Color32, CornerRadius, FontId, Sense, Stroke, Vec2};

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
