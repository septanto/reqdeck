//! Embedded [Lucide](https://lucide.dev) v1.86.0 icon font (`assets/lucide.ttf`).
//!
//! Codepoints correspond to Lucide v1.86.0's `codepoints.json` mapping (for example,
//! `send` = `"\u{e152}"`, `pin` = `"\u{e259}"`).

use eframe::egui::{self, FontFamily, RichText};
use std::sync::OnceLock;

pub(crate) const FONT_NAME: &str = "lucide";
pub(crate) const LUCIDE_TTF: &[u8] = include_bytes!("../assets/lucide.ttf");

pub const ALERT_CIRCLE: &str = "\u{e077}";
pub const BRACES: &str = "\u{e36a}";
pub const CHECK: &str = "\u{e06c}";
pub const CHEVRON_DOWN: &str = "\u{e06d}";
pub const CHEVRON_RIGHT: &str = "\u{e06f}";
pub const CHEVRONS_DOWN_UP: &str = "\u{e228}";
pub const CHEVRONS_UP_DOWN: &str = "\u{e211}";
pub const CODE: &str = "\u{e093}";
pub const COPY: &str = "\u{e09e}";
pub const DATABASE: &str = "\u{e0ad}";
pub const ELLIPSIS: &str = "\u{e0b9}";
pub const FILE: &str = "\u{e0c0}";
pub const FILE_BRACES: &str = "\u{e36b}";
pub const FILE_KEY: &str = "\u{e31d}";
pub const FILE_PLUS: &str = "\u{e0c9}";
pub const FILE_TEXT: &str = "\u{e0cc}";
pub const FOLDER: &str = "\u{e0d7}";
pub const FOLDER_INPUT: &str = "\u{e334}";
pub const FOLDER_OPEN: &str = "\u{e247}";
pub const FOLDER_PLUS: &str = "\u{e0d9}";
pub const GLOBE: &str = "\u{e0e8}";
pub const IMPORT: &str = "\u{e22f}";
pub const LAYOUT_LIST: &str = "\u{e1d9}";
pub const LIST: &str = "\u{e106}";
pub const MENU: &str = "\u{e115}";
pub const MOON: &str = "\u{e11e}";
pub const PANEL_BOTTOM: &str = "\u{e42c}";
pub const PANEL_LEFT_CLOSE: &str = "\u{e21c}";
pub const PANEL_LEFT_OPEN: &str = "\u{e21d}";
pub const PANEL_RIGHT: &str = "\u{e431}";
pub const PIN: &str = "\u{e259}";
pub const PLAY: &str = "\u{e13c}";
pub const PLUS: &str = "\u{e13d}";
pub const REFRESH_CW: &str = "\u{e145}";
pub const SAVE: &str = "\u{e14d}";
pub const SEARCH: &str = "\u{e151}";
pub const SEND: &str = "\u{e152}";
pub const SHIELD_ALERT: &str = "\u{e1fe}";
pub const SUN: &str = "\u{e178}";
pub const TEXT_WRAP: &str = "\u{e248}";
pub const TYPE: &str = "\u{e198}";
pub const VARIABLE: &str = "\u{e473}";
pub const X: &str = "\u{e1b2}";

pub fn family() -> FontFamily {
    static LUCIDE_FAMILY: OnceLock<FontFamily> = OnceLock::new();
    LUCIDE_FAMILY
        .get_or_init(|| FontFamily::Name(FONT_NAME.into()))
        .clone()
}

fn has_lucide_family_id() -> egui::Id {
    egui::Id::unique("reqdeck_has_lucide_family")
}

/// Whether the dedicated `"lucide"` font family is active in `ctx`'s current font atlas.
///
/// Cached in `ctx`'s temp data so rendering many icons per frame avoids locking
/// `ctx.fonts` and performing a `BTreeMap` lookup on every icon. Once active, the
/// family stays present across all subsequent [`crate::fonts::apply`] calls; while
/// inactive, re-checks at most once per pass.
fn has_lucide_family(ctx: &egui::Context) -> bool {
    let pass = ctx.cumulative_pass_nr();
    if let Some((cached_pass, has_family)) =
        ctx.data(|data| data.get_temp::<(u64, bool)>(has_lucide_family_id()))
        && (has_family || cached_pass == pass)
    {
        return has_family;
    }
    let lucide_family = family();
    let has_family = ctx.fonts(|fonts| fonts.definitions().families.contains_key(&lucide_family));
    ctx.data_mut(|data| data.insert_temp(has_lucide_family_id(), (pass, has_family)));
    has_family
}

/// Create [`RichText`] styled with the dedicated `"lucide"` font family when active.
pub fn rich(ctx: &egui::Context, icon: &str) -> RichText {
    let text = RichText::new(icon);
    if has_lucide_family(ctx) {
        text.family(family())
    } else {
        text
    }
}

/// Font for laying out or painting an icon at `size`.
///
/// Falls back to the proportional family (where the icon font is registered as a
/// lowest-priority fallback) while the dedicated family is not bound yet, e.g.
/// when [`crate::fonts::apply`] ran earlier in the same frame.
pub fn font(ctx: &egui::Context, size: f32) -> eframe::egui::FontId {
    eframe::egui::FontId::new(
        size,
        if has_lucide_family(ctx) {
            family()
        } else {
            FontFamily::Proportional
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::FontId;

    #[test]
    fn embedded_lucide_font_resolves_defined_icons() {
        let ctx = egui::Context::default();
        crate::fonts::apply_default(&ctx);
        ctx.run_ui(egui::RawInput::default(), |_ui| {})
            .textures_delta
            .clear();

        let lucide_font = FontId::new(13.5, family());
        let proportional_font = FontId::proportional(13.5);

        ctx.fonts_mut(|fonts| {
            for icon in [
                ALERT_CIRCLE,
                BRACES,
                CHECK,
                CHEVRON_DOWN,
                CHEVRON_RIGHT,
                CHEVRONS_DOWN_UP,
                CHEVRONS_UP_DOWN,
                CODE,
                COPY,
                DATABASE,
                ELLIPSIS,
                FILE,
                FILE_BRACES,
                FILE_KEY,
                FILE_PLUS,
                FILE_TEXT,
                FOLDER,
                FOLDER_INPUT,
                FOLDER_OPEN,
                FOLDER_PLUS,
                GLOBE,
                IMPORT,
                LAYOUT_LIST,
                LIST,
                MENU,
                MOON,
                PANEL_BOTTOM,
                PANEL_LEFT_CLOSE,
                PANEL_LEFT_OPEN,
                PANEL_RIGHT,
                PIN,
                PLAY,
                PLUS,
                REFRESH_CW,
                SAVE,
                SEARCH,
                SEND,
                SHIELD_ALERT,
                SUN,
                TEXT_WRAP,
                TYPE,
                VARIABLE,
                X,
            ] {
                assert!(
                    fonts.has_glyphs(&lucide_font, icon),
                    "missing glyph {icon:?} in lucide family"
                );
                assert!(
                    fonts.has_glyphs(&proportional_font, icon),
                    "missing glyph {icon:?} in proportional fallback"
                );
            }
        });
    }

    #[test]
    fn font_falls_back_before_apply_and_activates_lucide_after_next_pass() {
        let ctx = egui::Context::default();
        assert_eq!(font(&ctx, 13.0).family, FontFamily::Proportional);
        crate::fonts::apply_default(&ctx);
        ctx.run_ui(egui::RawInput::default(), |_ui| {})
            .textures_delta
            .clear();
        assert_eq!(font(&ctx, 13.0).family, family());
    }
}
