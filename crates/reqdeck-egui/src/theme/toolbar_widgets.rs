use super::{
    Palette, format_workspace_path, galley, galley_truncated, paint_focus_ring, shortcut_label,
    toolbar_icon_button,
};
use eframe::egui::{self, Color32, CornerRadius, FontId, Sense, Stroke, Vec2};
use std::path::Path;

/// Full-width workspace switcher card placed at the top of the left sidebar above Pinned & Explorer.
pub fn sidebar_workspace_button(
    ui: &mut egui::Ui,
    root: Option<&Path>,
    open: bool,
    p: &Palette,
) -> egui::Response {
    let icon_font = crate::icons::font(ui.ctx(), 13.5);
    let chevron_font = crate::icons::font(ui.ctx(), 12.0);
    let name_font = FontId::proportional(12.5);
    let sub_font = FontId::proportional(10.5);

    let has_workspace = root.is_some();
    let (icon, name, subtitle, display_path, accessible, hint) = match root {
        Some(root) => {
            let info = format_workspace_path(root);
            (
                crate::icons::FOLDER,
                info.folder_name,
                info.subtitle,
                info.display_path,
                root.display().to_string(),
                "Click for workspace actions".to_owned(),
            )
        }
        None => (
            crate::icons::FOLDER_PLUS,
            "Open workspace…".to_owned(),
            Some(format!("Choose a folder ({})", shortcut_label("O"))),
            "No workspace open".to_owned(),
            "Open workspace…".to_owned(),
            format!("Click to open a workspace folder ({})", shortcut_label("O")),
        ),
    };

    let width = ui.available_width().max(120.0);
    let height = 42.0;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());

    let (bg, stroke) = if open {
        (
            p.active_tint(p.accent),
            Stroke::new(1.0, p.tint(p.accent, if p.dark { 130 } else { 110 })),
        )
    } else if response.is_pointer_button_down_on() {
        (p.widget_active, Stroke::new(1.0, p.border))
    } else if response.hovered() {
        (
            p.tint(p.text, if p.dark { 18 } else { 12 }),
            Stroke::new(1.0, p.border),
        )
    } else {
        (
            p.tint(p.weak, if p.dark { 16 } else { 12 }),
            Stroke::new(1.0, p.tint(p.border, if p.dark { 150 } else { 185 })),
        )
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(8),
        bg,
        stroke,
        egui::StrokeKind::Inside,
    );
    paint_focus_ring(painter, rect, CornerRadius::same(8), &response, p);

    // Leading 26x26 icon badge.
    let pad_x = 8.0;
    let icon_box_size = 26.0;
    let icon_box = egui::Rect::from_min_size(
        egui::pos2(rect.left() + pad_x, rect.center().y - icon_box_size / 2.0),
        Vec2::splat(icon_box_size),
    );
    let (icon_box_bg, icon_color) = if has_workspace {
        (p.pill_bg(p.accent), p.accent)
    } else {
        (p.subtle_pill_bg(), p.weak)
    };
    painter.rect_filled(icon_box, CornerRadius::same(6), icon_box_bg);
    let icon_galley = galley(ui, icon, &icon_font, icon_color);
    painter.galley(
        icon_box.center() - icon_galley.size() / 2.0,
        icon_galley,
        icon_color,
    );

    // Trailing chevron when a workspace is open.
    let chevron_galley = has_workspace.then(|| {
        galley(
            ui,
            crate::icons::CHEVRON_DOWN,
            &chevron_font,
            Color32::PLACEHOLDER,
        )
    });
    let trailing_w = chevron_galley
        .as_ref()
        .map_or(pad_x, |g| pad_x + g.size().x + 6.0);

    // Text stack (workspace name + subtle location subtitle).
    let text_x = icon_box.right() + 8.0;
    let text_max_w = (rect.right() - trailing_w - text_x).max(20.0);
    let name_color = if has_workspace { p.text } else { p.weak };
    let name_galley = galley_truncated(ui, &name, text_max_w, &name_font, name_color);
    let sub_galley = subtitle
        .as_deref()
        .map(|sub| galley_truncated(ui, sub, text_max_w, &sub_font, p.weak));

    if let Some(sub_galley) = sub_galley {
        let gap_y = 1.0;
        let total_h = name_galley.size().y + gap_y + sub_galley.size().y;
        let top_y = rect.center().y - total_h / 2.0;
        let name_h = name_galley.size().y;
        painter.galley(egui::pos2(text_x, top_y), name_galley, name_color);
        painter.galley(
            egui::pos2(text_x, top_y + name_h + gap_y),
            sub_galley,
            p.weak,
        );
    } else {
        painter.galley(
            egui::pos2(text_x, rect.center().y - name_galley.size().y / 2.0),
            name_galley,
            name_color,
        );
    }

    if let Some(chevron_galley) = chevron_galley {
        let chevron_color = if open {
            p.accent
        } else if response.hovered() {
            p.text
        } else {
            p.weak
        };
        painter.galley(
            egui::pos2(
                rect.right() - pad_x - chevron_galley.size().x,
                rect.center().y - chevron_galley.size().y / 2.0,
            ),
            chevron_galley,
            chevron_color,
        );
    }

    let response = response.on_hover_ui(|ui| {
        ui.add(egui::Label::new(
            egui::RichText::new(&display_path).monospace(),
        ));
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

/// Compact `26×26` hamburger menu button (`☰`) aligned to the toolbar grid.
pub fn toolbar_menu_button(ui: &mut egui::Ui, open: bool, p: &Palette) -> egui::Response {
    let size = Vec2::splat(26.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());

    let (bg, stroke) = if open {
        (
            p.tint(p.accent, if p.dark { 36 } else { 24 }),
            Stroke::new(1.0, p.tint(p.accent, if p.dark { 120 } else { 100 })),
        )
    } else if response.is_pointer_button_down_on() {
        (p.widget_active, Stroke::NONE)
    } else if response.hovered() {
        (p.surface_hover(), Stroke::NONE)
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

    let fg = if open {
        p.accent
    } else if response.hovered() {
        p.text
    } else {
        p.weak
    };
    let icon_font = crate::icons::font(ui.ctx(), 14.5);
    let icon_galley = galley(ui, crate::icons::MENU, &icon_font, fg);
    painter.galley(rect.center() - icon_galley.size() / 2.0, icon_galley, fg);

    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Main menu")
    });
    response
}

/// Sleek recessed quick-find trigger pill (`[🔍 Find files & requests…   Ctrl+P]`) for the top toolbar.
/// Collapses to a 26×26 icon button when `compact` is true so narrow windows never overflow.
pub fn toolbar_search_button(
    ui: &mut egui::Ui,
    enabled: bool,
    width: f32,
    compact: bool,
    p: &Palette,
) -> egui::Response {
    if compact {
        return toolbar_icon_button(ui, crate::icons::SEARCH, "Find…", false, enabled, None, p);
    }
    let icon_font = crate::icons::font(ui.ctx(), 12.5);
    let label_font = FontId::proportional(12.0);
    let key_font = FontId::monospace(10.0);

    let size = Vec2::new(width.max(146.0), 26.0);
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
    let content_color = if !enabled {
        p.tint(p.weak, 95)
    } else if response.hovered() {
        p.text
    } else {
        p.weak
    };
    let icon_galley = galley(ui, crate::icons::SEARCH, &icon_font, content_color);
    let icon_w = icon_galley.size().x;
    painter.galley(
        egui::pos2(rect.left() + 9.0, cy - icon_galley.size().y / 2.0),
        icon_galley,
        content_color,
    );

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

    let label_x = rect.left() + 9.0 + icon_w + 6.0;
    let label_max_w = (key_rect.left() - 8.0 - label_x).max(20.0);
    let placeholder = if size.x >= 220.0 {
        "Find files & requests…"
    } else {
        "Find…"
    };
    let label_galley = galley_truncated(ui, placeholder, label_max_w, &label_font, content_color);
    painter.galley(
        egui::pos2(label_x, cy - label_galley.size().y / 2.0),
        label_galley,
        content_color,
    );

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, "Find…"));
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
        (p.active_tint(p.accent), Stroke::new(1.0, p.accent))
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
        egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), "Environment")
    });
    response
}

/// Compact `26px`-high Variables Inspector trigger button aligned to the top toolbar grid.
///
/// Renders `icons::VARIABLE` plus an optional active variable count badge when wide,
/// collapsing to a `26×26` icon button in compact mode or when count is zero.
pub fn toolbar_variables_button(
    ui: &mut egui::Ui,
    count: usize,
    open: bool,
    enabled: bool,
    compact: bool,
    p: &Palette,
) -> egui::Response {
    let show_count = enabled && !compact && count > 0;
    let icon_font = crate::icons::font(ui.ctx(), 13.5);
    let count_font = FontId::monospace(10.5);

    let count_text = show_count.then(|| count.to_string());
    let icon_galley = galley(ui, crate::icons::VARIABLE, &icon_font, Color32::PLACEHOLDER);
    let count_galley = count_text
        .as_deref()
        .map(|text| galley(ui, text, &count_font, Color32::PLACEHOLDER));

    let pad_x = 7.0;
    let gap = 4.0;
    let width = match &count_galley {
        Some(cg) => (pad_x * 2.0 + icon_galley.size().x + gap + cg.size().x).max(38.0),
        None => 26.0,
    };
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 26.0), sense);
    let hovered = response.hovered();
    let pressed = response.is_pointer_button_down_on();

    let (bg, stroke, fg) = if !enabled {
        (Color32::TRANSPARENT, Stroke::NONE, p.tint(p.weak, 95))
    } else if open {
        (
            p.active_tint(p.accent),
            Stroke::new(1.0, p.accent),
            p.accent,
        )
    } else if pressed {
        (p.widget_active, Stroke::new(1.0, p.border), p.text)
    } else if hovered {
        (
            p.widget_hover,
            Stroke::new(1.0, p.tint(p.text, if p.dark { 70 } else { 60 })),
            p.text,
        )
    } else if show_count {
        (p.widget, Stroke::new(1.0, p.border), p.text)
    } else {
        (Color32::TRANSPARENT, Stroke::NONE, p.weak)
    };

    let painter = ui.painter();
    let radius = CornerRadius::same(7);
    if bg != Color32::TRANSPARENT || stroke != Stroke::NONE {
        painter.rect(rect, radius, bg, stroke, egui::StrokeKind::Inside);
    }
    paint_focus_ring(painter, rect, radius, &response, p);

    let cy = rect.center().y;
    if let Some(cg) = count_galley {
        let icon_color = if open || hovered { p.accent } else { p.weak };
        let icon_w = icon_galley.size().x;
        painter.galley(
            egui::pos2(rect.left() + pad_x, cy - icon_galley.size().y / 2.0),
            icon_galley,
            icon_color,
        );
        painter.galley(
            egui::pos2(rect.left() + pad_x + icon_w + gap, cy - cg.size().y / 2.0),
            cg,
            fg,
        );
    } else {
        painter.galley(rect.center() - icon_galley.size() / 2.0, icon_galley, fg);
    }

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, "Variables"));
    response
}

/// `26×26` Scripts toggle button (`</>`) aligned to the top toolbar grid.
///
/// When enabled, highlights with the accent pill tint. When disabled, dims the `</>`
/// glyph inside a subtle bordered frame and paints a crisp circular danger `×` badge
/// at the bottom-right corner so bypassed sidecar scripts are unmistakable.
pub fn toolbar_scripts_button(
    ui: &mut egui::Ui,
    scripts_enabled: bool,
    enabled: bool,
    p: &Palette,
) -> egui::Response {
    let size = Vec2::splat(26.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let hovered = response.hovered();
    let pressed = response.is_pointer_button_down_on();

    let (bg, stroke, fg) = if !enabled {
        (Color32::TRANSPARENT, Stroke::NONE, p.tint(p.weak, 95))
    } else if scripts_enabled {
        let bg = if pressed {
            p.widget_active
        } else if hovered {
            p.hover_tint(p.accent)
        } else {
            p.pill_bg(p.accent)
        };
        (bg, Stroke::NONE, p.accent)
    } else {
        let bg = if pressed {
            p.widget_active
        } else if hovered {
            p.surface_hover()
        } else {
            p.tint(p.weak, if p.dark { 20 } else { 14 })
        };
        let stroke = Stroke::new(1.0, p.tint(p.border, if p.dark { 220 } else { 200 }));
        let fg = if hovered {
            p.text
        } else {
            p.tint(p.weak, if p.dark { 175 } else { 165 })
        };
        (bg, stroke, fg)
    };

    let painter = ui.painter();
    let radius = CornerRadius::same(7);
    if bg != Color32::TRANSPARENT || stroke != Stroke::NONE {
        painter.rect(rect, radius, bg, stroke, egui::StrokeKind::Inside);
    }
    paint_focus_ring(painter, rect, radius, &response, p);

    let icon_font = crate::icons::font(ui.ctx(), 14.0);
    let icon_galley = galley(ui, crate::icons::CODE, &icon_font, fg);
    painter.galley(rect.center() - icon_galley.size() / 2.0, icon_galley, fg);

    if enabled && !scripts_enabled {
        let badge_center = egui::pos2(rect.right() - 2.0, rect.bottom() - 2.0);
        // Subtle cutout ring matching toolbar fill so the corner badge stays crisp.
        painter.circle_filled(badge_center, 7.0, p.toolbar);
        painter.circle_filled(badge_center, 5.5, p.danger);
        let x_font = crate::icons::font(ui.ctx(), 8.0);
        let x_galley = galley(ui, crate::icons::X, &x_font, p.on_accent);
        painter.galley(badge_center - x_galley.size() / 2.0, x_galley, p.on_accent);
    }

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, "Scripts"));
    response
}

/// Compact `26px`-high segmented Light / Dark theme pill (`[☀ | 🌙]`) matching
/// ReqDeck's segmented controls. Returns `Some(new_dark)` when clicked.
pub fn toolbar_theme_toggle(ui: &mut egui::Ui, dark: bool, p: &Palette) -> Option<bool> {
    let seg_w = 24.0;
    let seg_h = 20.0;
    let inner_pad = 3.0;
    let gap = 2.0;
    let total = Vec2::new(seg_w * 2.0 + gap + inner_pad * 2.0, 26.0);
    let (track_rect, _) = ui.allocate_exact_size(total, Sense::hover());

    ui.painter().rect(
        track_rect,
        CornerRadius::same(7),
        p.panel,
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );

    let light_rect = egui::Rect::from_min_size(
        egui::pos2(
            track_rect.left() + inner_pad,
            track_rect.center().y - seg_h / 2.0,
        ),
        Vec2::new(seg_w, seg_h),
    );
    let dark_rect = egui::Rect::from_min_size(
        egui::pos2(light_rect.right() + gap, light_rect.top()),
        Vec2::new(seg_w, seg_h),
    );

    let light_resp = paint_theme_segment(ui, light_rect, crate::icons::SUN, "Light", !dark, p)
        .on_hover_text("Switch to light theme");
    let dark_resp = paint_theme_segment(ui, dark_rect, crate::icons::MOON, "Dark", dark, p)
        .on_hover_text("Switch to dark theme");

    if light_resp.clicked() && dark {
        Some(false)
    } else if dark_resp.clicked() && !dark {
        Some(true)
    } else {
        None
    }
}

fn paint_theme_segment(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    icon: &str,
    label: &str,
    selected: bool,
    p: &Palette,
) -> egui::Response {
    let id = ui.make_persistent_id(("toolbar_theme_seg", label));
    let response = ui.interact(rect, id, Sense::click());

    let bg = if selected {
        p.tint(p.accent, if p.dark { 46 } else { 28 })
    } else if response.hovered() {
        p.tint(p.text, if p.dark { 18 } else { 12 })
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
    let icon_font = crate::icons::font(ui.ctx(), 12.5);
    let icon_galley = galley(ui, icon, &icon_font, fg);
    ui.painter()
        .galley(rect.center() - icon_galley.size() / 2.0, icon_galley, fg);

    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
    });
    response
}

// Dropdown rows ----------------------------------------------------------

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
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 28.0), sense);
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

struct DropdownItemSpec<'a> {
    icon: &'a str,
    label: &'a str,
    shortcut: Option<&'a str>,
    enabled: bool,
    dot: Option<Color32>,
    override_color: Option<Color32>,
}

fn dropdown_item_with_spec(
    ui: &mut egui::Ui,
    spec: &DropdownItemSpec<'_>,
    p: &Palette,
) -> egui::Response {
    let DropdownItemSpec {
        icon,
        label,
        shortcut,
        enabled,
        dot,
        override_color,
    } = *spec;
    let (rect, response) = allocate_dropdown_row(ui, 180.0, enabled, false, p);
    let painter = ui.painter();
    let cy = rect.center().y;

    let icon_color = override_color.unwrap_or_else(|| {
        if !enabled {
            p.tint(p.weak, 95)
        } else if response.hovered() {
            p.accent
        } else {
            p.weak
        }
    });
    let icon_font = crate::icons::font(ui.ctx(), 13.5);
    let icon_galley = galley(ui, icon, &icon_font, icon_color);
    let icon_slot_center_x = rect.left() + 16.0;
    painter.galley(
        egui::pos2(
            icon_slot_center_x - icon_galley.size().x / 2.0,
            cy - icon_galley.size().y / 2.0,
        ),
        icon_galley,
        icon_color,
    );

    let key_layout = shortcut.map(|shortcut| {
        let key_font = FontId::monospace(10.5);
        let key_color = if enabled { p.weak } else { p.tint(p.weak, 90) };
        let key_galley = galley(ui, shortcut, &key_font, key_color);
        let pad = Vec2::new(5.0, 2.0);
        let key_size = key_galley.size() + pad * 2.0;
        let key_rect = egui::Rect::from_min_size(
            egui::pos2(rect.right() - 8.0 - key_size.x, cy - key_size.y / 2.0),
            key_size,
        );
        (key_rect, pad, key_galley, key_color)
    });

    let label_x = rect.left() + 32.0;
    let right_limit = key_layout
        .as_ref()
        .map_or(rect.right() - 8.0, |(key_rect, ..)| key_rect.left() - 8.0);
    let dot_reserve = if enabled && dot.is_some() { 14.0 } else { 0.0 };
    let label_max_w = (right_limit - dot_reserve - label_x).max(16.0);

    let text_color =
        override_color.unwrap_or_else(|| if enabled { p.text } else { p.tint(p.weak, 105) });
    let label_font = FontId::proportional(12.5);
    let label_galley = galley_truncated(ui, label, label_max_w, &label_font, text_color);
    let label_w = label_galley.size().x;
    painter.galley(
        egui::pos2(label_x, cy - label_galley.size().y / 2.0),
        label_galley,
        text_color,
    );

    if enabled && let Some(dot_color) = dot {
        painter.circle_filled(egui::pos2(label_x + label_w + 8.0, cy), 3.0, dot_color);
    }

    if let Some((key_rect, pad, key_galley, key_color)) = key_layout {
        painter.rect_filled(
            key_rect,
            CornerRadius::same(4),
            p.tint(p.weak, if p.dark { 20 } else { 16 }),
        );
        painter.galley(key_rect.left_top() + pad, key_galley, key_color);
    }

    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    response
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
    dropdown_item_with_spec(
        ui,
        &DropdownItemSpec {
            icon,
            label,
            shortcut,
            enabled,
            dot,
            override_color: None,
        },
        p,
    )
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
    let (rect, response) = allocate_dropdown_row(ui, 170.0, true, selected, p);
    let painter = ui.painter();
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
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
    });
    response
}

/// Full-width warning-tinted dropdown row used for security actions like `Revoke script trust`.
pub fn dropdown_warning_item(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    p: &Palette,
) -> egui::Response {
    dropdown_item_with_spec(
        ui,
        &DropdownItemSpec {
            icon,
            label,
            shortcut: None,
            enabled: true,
            dot: None,
            override_color: Some(p.warning),
        },
        p,
    )
}
