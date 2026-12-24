use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, FontId, Margin, Shadow, Stroke, Vec2, Visuals,
    style::WidgetVisuals,
};
use std::path::Path;

/// `0xrrggbb` palette literal helper.
pub(crate) const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb(
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    )
}

/// Syntax-highlighting colors for `.http`, `.env`, and JSON editors/viewers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyntaxPalette {
    pub plain: Color32,
    pub comment: Color32,
    pub separator: Color32,
    pub method: Color32,
    pub url: Color32,
    pub header: Color32,
    pub variable: Color32,
    pub missing: Color32,
    pub string: Color32,
    pub number: Color32,
}

impl SyntaxPalette {
    pub const fn new(dark: bool) -> Self {
        if dark {
            Self {
                plain: Color32::from_rgb(215, 215, 220),
                comment: Color32::from_rgb(135, 150, 135),
                separator: Color32::from_rgb(235, 175, 95),
                method: Color32::from_rgb(100, 210, 165),
                url: Color32::from_rgb(120, 185, 245),
                header: Color32::from_rgb(190, 155, 240),
                variable: Color32::from_rgb(245, 205, 100),
                missing: Color32::from_rgb(244, 71, 71),
                string: Color32::from_rgb(155, 205, 145),
                number: Color32::from_rgb(235, 165, 115),
            }
        } else {
            Self {
                plain: Color32::from_rgb(35, 40, 45),
                comment: Color32::from_rgb(105, 115, 105),
                separator: Color32::from_rgb(145, 75, 15),
                method: Color32::from_rgb(15, 120, 75),
                url: Color32::from_rgb(25, 90, 165),
                header: Color32::from_rgb(110, 50, 155),
                variable: Color32::from_rgb(150, 100, 0),
                missing: Color32::from_rgb(205, 49, 49),
                string: Color32::from_rgb(60, 120, 40),
                number: Color32::from_rgb(160, 70, 30),
            }
        }
    }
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
    /// Syntax-highlighting colors for this mode.
    pub syntax: SyntaxPalette,
}

impl Palette {
    pub fn of(ctx: &egui::Context) -> Self {
        Self::new(ctx.theme() == egui::Theme::Dark)
    }

    pub const fn new(dark: bool) -> Self {
        let syntax = SyntaxPalette::new(dark);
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
                syntax,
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
                syntax,
            }
        }
    }

    /// A translucent tint of `color`, for pill backgrounds and selection.
    pub fn tint(&self, color: Color32, alpha: u8) -> Color32 {
        let [red, green, blue, _] = color.to_array();
        Color32::from_rgba_unmultiplied(red, green, blue, alpha)
    }

    /// Mode-adaptive translucent tint of `color`.
    pub fn adaptive_tint(&self, color: Color32, dark_alpha: u8, light_alpha: u8) -> Color32 {
        self.tint(color, if self.dark { dark_alpha } else { light_alpha })
    }

    /// Soft semantic pill background tinted from `color`.
    pub fn pill_bg(&self, color: Color32) -> Color32 {
        self.adaptive_tint(color, 40, 26)
    }

    /// Neutral muted pill background (counts, format labels, subtle badges).
    pub fn subtle_pill_bg(&self) -> Color32 {
        self.adaptive_tint(self.text, 20, 12)
    }

    /// Standard row/item hover fill.
    pub fn hover_bg(&self) -> Color32 {
        self.adaptive_tint(self.text, 14, 10)
    }

    /// Subtle row hover fill (cards, tables, headers).
    pub fn subtle_hover_bg(&self) -> Color32 {
        self.adaptive_tint(self.text, 10, 7)
    }

    /// Prominent surface hover fill (icon buttons, chevrons, compact controls).
    pub fn surface_hover(&self) -> Color32 {
        self.adaptive_tint(self.text, 22, 14)
    }

    /// Soft tinted fill for active/selected interactive controls.
    pub fn active_tint(&self, color: Color32) -> Color32 {
        self.adaptive_tint(color, 34, 22)
    }

    /// Stronger tinted fill for hovered accent controls.
    pub fn hover_tint(&self, color: Color32) -> Color32 {
        self.adaptive_tint(color, 62, 44)
    }

    /// Mode-adaptive icon color for `.env` files (bright emerald when active, softer emerald otherwise).
    pub fn env_icon_color(&self, active: bool) -> Color32 {
        if active {
            self.success
        } else {
            self.adaptive_tint(self.success, 175, 190)
        }
    }

    /// Muted gutter line-number color shared by editors and response viewers.
    pub fn gutter_line_number(&self) -> Color32 {
        self.adaptive_tint(self.weak, 140, 165)
    }

    /// Checkerboard tile colors (`(light_tile, dark_tile)`) for transparent image previews.
    pub fn checkerboard(&self) -> (Color32, Color32) {
        if self.dark {
            (rgb(0x3a3e4a), rgb(0x282b35))
        } else {
            (rgb(0xe8ebf2), rgb(0xd0d5e0))
        }
    }

    /// Shared elevation shadow for modal dialogs.
    pub fn modal_shadow(&self) -> Shadow {
        Shadow {
            offset: [0, 12],
            blur: 40,
            spread: 0,
            color: Color32::from_black_alpha(if self.dark { 190 } else { 90 }),
        }
    }

    /// Shared elevation shadow for floating dropdowns and popovers.
    pub fn popup_shadow(&self) -> Shadow {
        Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(if self.dark { 150 } else { 70 }),
        }
    }
}

/// Install the Posterman style for one mode. Re-run when toggling themes.
pub fn apply(ctx: &egui::Context, dark: bool, editor_font_size: f32) {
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
    let mono_size = posterman_core::state::clamp_editor_font_size(editor_font_size);
    style.text_styles = [
        (egui::TextStyle::Heading, FontId::proportional(18.0)),
        (egui::TextStyle::Body, FontId::proportional(13.5)),
        (egui::TextStyle::Button, FontId::proportional(13.5)),
        (egui::TextStyle::Monospace, FontId::monospace(mono_size)),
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
    v.code.bg_color = p.faint;
    v.hyperlink_color = p.accent;
    v.error_fg_color = p.danger;
    v.warn_fg_color = p.warning;
    v.weak_text_color = Some(p.weak);
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(10);
    v.window_shadow = p.modal_shadow();
    v.popup_shadow = p.popup_shadow();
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

/// Explorer-consistent file-type Lucide icon and tint color for a workspace file path.
pub fn file_icon(path: &Path, is_active_env: bool, p: &Palette) -> (&'static str, Color32) {
    match posterman_core::editor::SyntaxKind::for_path(path) {
        posterman_core::editor::SyntaxKind::Http => (crate::icons::GLOBE, p.accent),
        posterman_core::editor::SyntaxKind::Env => {
            (crate::icons::FILE_KEY, p.env_icon_color(is_active_env))
        }
        posterman_core::editor::SyntaxKind::Js => (crate::icons::CODE, p.warning),
        posterman_core::editor::SyntaxKind::Plain => {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if matches!(ext.as_str(), "json" | "yaml" | "yml" | "toml") {
                (crate::icons::FILE_BRACES, p.weak)
            } else if matches!(ext.as_str(), "md" | "txt") {
                (crate::icons::FILE_TEXT, p.weak)
            } else {
                (crate::icons::FILE, p.weak)
            }
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn file_icon_delegates_to_syntax_kind_and_covers_js_sidecars() {
        let p = Palette::new(true);
        assert_eq!(
            file_icon(Path::new("api/users.http"), false, &p),
            (crate::icons::GLOBE, p.accent)
        );
        assert_eq!(
            file_icon(Path::new("env/prod.env"), true, &p),
            (crate::icons::FILE_KEY, p.success)
        );
        assert_eq!(
            file_icon(Path::new(".env.local"), false, &p),
            (crate::icons::FILE_KEY, p.env_icon_color(false))
        );
        assert_eq!(
            file_icon(Path::new("api/users.http.js"), false, &p),
            (crate::icons::CODE, p.warning)
        );
        assert_eq!(
            file_icon(Path::new("schema.yaml"), false, &p),
            (crate::icons::FILE_BRACES, p.weak)
        );
        assert_eq!(
            file_icon(Path::new("README.md"), false, &p),
            (crate::icons::FILE_TEXT, p.weak)
        );
        assert_eq!(
            file_icon(Path::new("notes.bin"), false, &p),
            (crate::icons::FILE, p.weak)
        );
    }
}
