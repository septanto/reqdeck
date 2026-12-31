use super::{
    CONTROL_HEIGHT, Palette, Tip, format_workspace_path, galley, galley_truncated, method_color,
    more_button, paint_focus_ring, shortcut_label, toolbar_icon_button,
};
use eframe::egui::{self, Color32, CornerRadius, FontId, Sense, Stroke, Vec2};
use std::path::Path;

/// Full-width workspace switcher row placed at the top of the left sidebar.
pub fn sidebar_workspace_button(
    ui: &mut egui::Ui,
    root: Option<&Path>,
    open: bool,
    p: &Palette,
) -> egui::Response {
    let (name, display_path, accessible, hint) = match root {
        Some(root) => {
            let info = format_workspace_path(root);
            (
                info.folder_name,
                info.display_path,
                root.display().to_string(),
                "Click for workspace actions".to_owned(),
            )
        }
        None => (
            "Open workspace…".to_owned(),
            "No workspace open".to_owned(),
            "Open workspace…".to_owned(),
            format!("Click to open a workspace folder ({})", shortcut_label("O")),
        ),
    };

    let size = Vec2::new(ui.available_width().max(120.0), CONTROL_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let radius = CornerRadius::same(6);
    let highlighted = open || response.hovered();
    if highlighted {
        ui.painter().rect_filled(rect, radius, p.hover_bg());
    }
    paint_focus_ring(ui.painter(), rect, radius, &response, p);

    let mut right = rect.right() - 8.0;
    if root.is_some() {
        let color = if highlighted { p.text } else { p.weak };
        let chevron = galley(
            ui,
            crate::icons::CHEVRON_DOWN,
            &crate::icons::font(ui.ctx(), 16.0),
            color,
        );
        right -= chevron.size().x;
        ui.painter().galley(
            egui::pos2(right, rect.center().y - chevron.size().y / 2.0),
            chevron,
            color,
        );
        right -= 8.0;
    }
    let left = rect.left() + 8.0;
    let color = if root.is_some() { p.text } else { p.weak };
    let name = galley_truncated(
        ui,
        &name,
        (right - left).max(20.0),
        &FontId::proportional(15.0),
        color,
    );
    ui.painter().galley(
        egui::pos2(left, rect.center().y - name.size().y / 2.0),
        name,
        color,
    );

    let response = response.on_hover_ui(|ui| {
        ui.label(egui::RichText::new(&display_path).monospace().small());
        ui.label(egui::RichText::new(&hint).small().color(p.weak));
    });
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &accessible)
    });
    response
}

/// Recessed path card rendered at the top of the workspace popover, displaying a
/// location badge (e.g. `WSL · ARCHVCP` or `WORKSPACE`), an inline `Copy` button
/// (accessible label `"Copy path"`), and the cleaned wrapped monospace path.
/// Returns `true` when the inline Copy button is clicked.
pub fn workspace_popover_path_card(ui: &mut egui::Ui, root: &Path, p: &Palette) -> bool {
    let info = format_workspace_path(root);
    let mut copy_clicked = false;
    egui::Frame::new()
        .fill(p.text_edit)
        .corner_radius(7)
        .stroke(Stroke::new(1.0, p.tint(p.border, 210)))
        .inner_margin(egui::Margin::symmetric(9, 7))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let badge_text = info.location_badge.to_ascii_uppercase();
                let badge_font = FontId::proportional(9.5);
                let badge_galley = galley(ui, &badge_text, &badge_font, p.accent);
                let badge_size = badge_galley.size() + Vec2::new(10.0, 4.0);
                let (badge_rect, _) = ui.allocate_exact_size(badge_size, Sense::hover());
                ui.painter()
                    .rect_filled(badge_rect, CornerRadius::same(4), p.pill_bg(p.accent));
                ui.painter().galley(
                    badge_rect.center() - badge_galley.size() / 2.0,
                    badge_galley,
                    p.accent,
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let icon_font = crate::icons::font(ui.ctx(), 11.0);
                    let label_font = FontId::proportional(10.5);
                    let icon_galley =
                        galley(ui, crate::icons::COPY, &icon_font, Color32::PLACEHOLDER);
                    let text_galley = galley(ui, "Copy", &label_font, Color32::PLACEHOLDER);
                    let pad = Vec2::new(6.0, 2.5);
                    let gap = 4.0;
                    let btn_size = Vec2::new(
                        pad.x * 2.0 + icon_galley.size().x + gap + text_galley.size().x,
                        icon_galley.size().y.max(text_galley.size().y) + pad.y * 2.0,
                    );
                    let (btn_rect, btn_resp) = ui.allocate_exact_size(btn_size, Sense::click());
                    let bg = if btn_resp.is_pointer_button_down_on() {
                        p.widget_active
                    } else if btn_resp.hovered() {
                        p.widget_hover
                    } else {
                        p.subtle_pill_bg()
                    };
                    let fg = if btn_resp.hovered() { p.text } else { p.weak };
                    ui.painter()
                        .rect_filled(btn_rect, CornerRadius::same(5), bg);
                    paint_focus_ring(ui.painter(), btn_rect, CornerRadius::same(5), &btn_resp, p);
                    let cy = btn_rect.center().y;
                    let icon_w = icon_galley.size().x;
                    ui.painter().galley(
                        egui::pos2(btn_rect.left() + pad.x, cy - icon_galley.size().y / 2.0),
                        icon_galley,
                        fg,
                    );
                    ui.painter().galley(
                        egui::pos2(
                            btn_rect.left() + pad.x + icon_w + gap,
                            cy - text_galley.size().y / 2.0,
                        ),
                        text_galley,
                        fg,
                    );
                    btn_resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Copy path")
                    });
                    if btn_resp.on_hover_text("Copy workspace path").clicked() {
                        copy_clicked = true;
                    }
                });
            });

            ui.add_space(5.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&info.display_path)
                        .small()
                        .monospace()
                        .color(p.weak),
                )
                .wrap(),
            );
        });
    copy_clicked
}

/// Quick-find field (`[🔍 Find files and requests   Ctrl+P]`) centered in the top toolbar.
/// Collapses to an icon button when `compact` is true so narrow windows never overflow.
pub fn toolbar_search_button(
    ui: &mut egui::Ui,
    enabled: bool,
    width: f32,
    compact: bool,
    p: &Palette,
) -> egui::Response {
    if compact {
        return toolbar_icon_button(ui, crate::icons::SEARCH, "Find…", false, enabled, p);
    }
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width.max(146.0), CONTROL_HEIGHT), sense);
    let hovered = enabled && response.hovered();

    let radius = CornerRadius::same(6);
    let border = if hovered {
        p.tint(p.text, if p.dark { 70 } else { 60 })
    } else {
        p.border
    };
    ui.painter().rect(
        rect,
        radius,
        p.text_edit,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    paint_focus_ring(ui.painter(), rect, radius, &response, p);

    let cy = rect.center().y;
    let color = if !enabled {
        p.tint(p.weak, 95)
    } else if hovered {
        p.text
    } else {
        p.weak
    };
    let icon = galley(
        ui,
        crate::icons::SEARCH,
        &crate::icons::font(ui.ctx(), 16.0),
        color,
    );
    let label_x = rect.left() + 8.0 + icon.size().x + 8.0;
    ui.painter().galley(
        egui::pos2(rect.left() + 8.0, cy - icon.size().y / 2.0),
        icon,
        color,
    );

    let key_color = if enabled { p.weak } else { p.tint(p.weak, 95) };
    let key = galley(
        ui,
        &shortcut_label("P"),
        &FontId::proportional(11.0),
        key_color,
    );
    let key_x = rect.right() - 9.0 - key.size().x;
    ui.painter()
        .galley(egui::pos2(key_x, cy - key.size().y / 2.0), key, key_color);

    let placeholder = if rect.width() >= 240.0 {
        "Find files and requests"
    } else {
        "Find…"
    };
    let label = galley_truncated(
        ui,
        placeholder,
        (key_x - 8.0 - label_x).max(20.0),
        &FontId::proportional(13.0),
        color,
    );
    ui.painter()
        .galley(egui::pos2(label_x, cy - label.size().y / 2.0), label, color);

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, "Find…"));
    response
}

/// Environment selector (`[● name ⌄]`) with semantic `ComboBox` role. The dot is green while an
/// environment is selected.
pub fn toolbar_env_button(
    ui: &mut egui::Ui,
    label: &str,
    has_env: bool,
    open: bool,
    compact: bool,
    p: &Palette,
) -> egui::Response {
    let (text, max_label_w) = match (has_env, compact) {
        (true, true) => (label, 68.0),
        (true, false) => (label, 180.0),
        (false, true) => ("No env", 68.0),
        (false, false) => ("No environment", 180.0),
    };
    let text_color = if has_env { p.text } else { p.weak };
    let text = galley_truncated(
        ui,
        text,
        max_label_w,
        &FontId::proportional(13.0),
        text_color,
    );
    let chevron_color = if open { p.text } else { p.weak };
    let chevron = galley(
        ui,
        crate::icons::CHEVRON_DOWN,
        &crate::icons::font(ui.ctx(), 16.0),
        chevron_color,
    );

    let pad_x = 12.0;
    let dot = 8.0;
    let gap = 8.0;
    let width = pad_x * 2.0 + dot + gap + text.size().x + gap + chevron.size().x;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, CONTROL_HEIGHT), Sense::click());
    let bg = if open {
        p.widget_active
    } else if response.hovered() {
        p.widget_hover
    } else {
        p.widget
    };
    let radius = CornerRadius::same(6);
    ui.painter().rect(
        rect,
        radius,
        bg,
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );
    paint_focus_ring(ui.painter(), rect, radius, &response, p);

    let cy = rect.center().y;
    let dot_x = rect.left() + pad_x + dot / 2.0;
    ui.painter().circle_filled(
        egui::pos2(dot_x, cy),
        dot / 2.0,
        if has_env { p.success } else { p.weak },
    );
    ui.painter().galley(
        egui::pos2(rect.left() + pad_x + dot + gap, cy - text.size().y / 2.0),
        text,
        text_color,
    );
    ui.painter().galley(
        egui::pos2(
            rect.right() - pad_x - chevron.size().x,
            cy - chevron.size().y / 2.0,
        ),
        chevron,
        chevron_color,
    );

    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), "Environment")
    });
    response
}

// Dropdown rows ----------------------------------------------------------

const DROPDOWN_ROW_HEIGHT: f32 = 32.0;
const DROPDOWN_PAD_X: f32 = 14.0;

/// Quiet section label inside a dropdown menu.
pub fn dropdown_section(ui: &mut egui::Ui, title: &str, p: &Palette) {
    let width = ui.available_width().max(160.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::hover());
    let label = galley(ui, title, &FontId::proportional(11.0), p.weak);
    ui.painter().galley(
        egui::pos2(
            rect.left() + DROPDOWN_PAD_X,
            rect.center().y - label.size().y / 2.0,
        ),
        label,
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

fn allocate_dropdown_row(
    ui: &mut egui::Ui,
    min_width: f32,
    enabled: bool,
    selected: bool,
    p: &Palette,
) -> (egui::Rect, egui::Response) {
    let width = ui.available_width().max(min_width);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, DROPDOWN_ROW_HEIGHT), sense);
    let bg = if !enabled {
        Color32::TRANSPARENT
    } else if selected {
        p.active_tint(p.accent)
    } else if response.is_pointer_button_down_on() {
        p.widget_active
    } else if response.hovered() {
        p.tint(p.text, if p.dark { 18 } else { 12 })
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
    }
    paint_focus_ring(ui.painter(), rect, CornerRadius::same(6), &response, p);
    (rect, response)
}

/// Paint a dropdown row's label and optional muted trailing text.
fn paint_dropdown_row(
    ui: &egui::Ui,
    rect: egui::Rect,
    label: &str,
    label_color: Color32,
    trailing: Option<(&str, Color32)>,
) {
    let cy = rect.center().y;
    let mut right = rect.right() - DROPDOWN_PAD_X;
    if let Some((text, color)) = trailing {
        let text = galley(ui, text, &FontId::proportional(11.0), color);
        right -= text.size().x;
        ui.painter()
            .galley(egui::pos2(right, cy - text.size().y / 2.0), text, color);
        right -= 8.0;
    }
    let left = rect.left() + DROPDOWN_PAD_X;
    let label = galley_truncated(
        ui,
        label,
        (right - left).max(16.0),
        &FontId::proportional(13.0),
        label_color,
    );
    ui.painter().galley(
        egui::pos2(left, cy - label.size().y / 2.0),
        label,
        label_color,
    );
}

/// Full-width dropdown menu row with an optional muted trailing hint (keyboard shortcut or
/// current value).
pub fn dropdown_item(
    ui: &mut egui::Ui,
    label: &str,
    trailing: Option<&str>,
    enabled: bool,
    p: &Palette,
) -> egui::Response {
    let (rect, response) = allocate_dropdown_row(ui, 180.0, enabled, false, p);
    let (fg, trailing_fg) = if enabled {
        (p.text, p.weak)
    } else {
        (p.tint(p.weak, 105), p.tint(p.weak, 90))
    };
    paint_dropdown_row(
        ui,
        rect,
        label,
        fg,
        trailing.map(|text| (text, trailing_fg)),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    response
}

/// Full-width selectable dropdown menu row with a trailing checkmark when selected.
pub fn dropdown_check_item(
    ui: &mut egui::Ui,
    label: &str,
    selected: bool,
    p: &Palette,
) -> egui::Response {
    let (rect, response) = allocate_dropdown_row(ui, 170.0, true, selected, p);
    // Keep room for the checkmark so labels never shift when toggled.
    let text_rect = rect.with_max_x(rect.right() - 20.0);
    let fg = if selected { p.accent } else { p.text };
    paint_dropdown_row(ui, text_rect, label, fg, None);
    if selected {
        let check = galley(
            ui,
            crate::icons::CHECK,
            &crate::icons::font(ui.ctx(), 14.0),
            p.accent,
        );
        ui.painter().galley(
            egui::pos2(
                rect.right() - DROPDOWN_PAD_X - check.size().x,
                rect.center().y - check.size().y / 2.0,
            ),
            check,
            p.accent,
        );
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
    });
    response
}

/// Full-width selectable request row for an in-file request picker, with a fixed-width
/// color-coded HTTP method column, truncated request name, and trailing checkmark when selected.
pub fn dropdown_request_item(
    ui: &mut egui::Ui,
    method: Option<&str>,
    name: &str,
    request_id: Option<&str>,
    selected: bool,
    p: &Palette,
) -> egui::Response {
    const METHOD_COL_WIDTH: f32 = 58.0;
    const METHOD_GAP: f32 = 8.0;

    let (rect, response) = allocate_dropdown_row(ui, 220.0, true, selected, p);
    let cy = rect.center().y;
    let left = rect.left() + DROPDOWN_PAD_X;
    let right = rect.right() - DROPDOWN_PAD_X - 20.0;

    if let Some(method) = method {
        let color = method_color(method, p);
        let method_galley = galley_truncated(
            ui,
            method,
            METHOD_COL_WIDTH,
            &FontId::proportional(11.0),
            color,
        );
        ui.painter().galley(
            egui::pos2(left, cy - method_galley.size().y / 2.0),
            method_galley,
            color,
        );
    }

    let display_name = match request_id {
        Some(id) => format!("{name} (#{id})"),
        None => name.to_owned(),
    };
    let name_left = left + METHOD_COL_WIDTH + METHOD_GAP;
    let name_color = if selected { p.accent } else { p.text };
    let name_galley = galley_truncated(
        ui,
        &display_name,
        (right - name_left).max(16.0),
        &FontId::proportional(13.0),
        name_color,
    );
    ui.painter().galley(
        egui::pos2(name_left, cy - name_galley.size().y / 2.0),
        name_galley,
        name_color,
    );

    if selected {
        let check = galley(
            ui,
            crate::icons::CHECK,
            &crate::icons::font(ui.ctx(), 14.0),
            p.accent,
        );
        ui.painter().galley(
            egui::pos2(
                rect.right() - DROPDOWN_PAD_X - check.size().x,
                cy - check.size().y / 2.0,
            ),
            check,
            p.accent,
        );
    }

    let accessible_label = match method {
        Some(method) => format!("{method} {display_name}"),
        None => display_name,
    };
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            selected,
            accessible_label.clone(),
        )
    });
    response
}

/// Full-width warning-tinted dropdown row used for security actions like `Revoke script trust`.
pub fn dropdown_warning_item(ui: &mut egui::Ui, label: &str, p: &Palette) -> egui::Response {
    let (rect, response) = allocate_dropdown_row(ui, 180.0, true, false, p);
    paint_dropdown_row(ui, rect, label, p.warning, None);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    response
}

/// `⋯` button with a right-aligned menu of secondary actions. `active` tints the button while a
/// setting inside the menu changes what is currently shown.
pub fn more_menu(
    ui: &mut egui::Ui,
    popup_id: egui::Id,
    label: &str,
    active: bool,
    p: &Palette,
    content: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let button = more_button(ui, label, open, active, p).tip(label, None);
    egui::Popup::menu(&button)
        .id(popup_id)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(6.0)
        .width(248.0)
        .frame(super::dropdown_frame(p))
        .show(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);
            content(ui);
        });
    button
}
