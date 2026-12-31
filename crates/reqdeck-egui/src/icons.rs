//! Embedded [Lucide](https://lucide.dev) v1.86.0 icon font (`assets/lucide.ttf`).
//!
//! Codepoints correspond to Lucide v1.86.0's `codepoints.json` mapping (for example,
//! `send` = `"\u{e152}"`, `pin` = `"\u{e259}"`).

use eframe::egui::{self, FontFamily, RichText};
use std::sync::OnceLock;

pub(crate) const FONT_NAME: &str = "lucide";
pub(crate) const LUCIDE_TTF: &[u8] = include_bytes!("../assets/lucide.ttf");

pub const ALERT_CIRCLE: &str = "\u{e077}";
pub const ARROW_DOWN: &str = "\u{e042}";
pub const ARROW_UP: &str = "\u{e04a}";
pub const CHECK: &str = "\u{e06c}";
pub const CHEVRON_DOWN: &str = "\u{e06d}";
pub const CHEVRON_RIGHT: &str = "\u{e06f}";
pub const CIRCLE: &str = "\u{e076}";
pub const CODE: &str = "\u{e093}";
pub const COPY: &str = "\u{e09e}";
pub const FILE: &str = "\u{e0c0}";
pub const FILE_KEY: &str = "\u{e31d}";
pub const GLOBE: &str = "\u{e0e8}";
pub const MENU: &str = "\u{e115}";
pub const PANEL_LEFT_CLOSE: &str = "\u{e21c}";
pub const PANEL_LEFT_OPEN: &str = "\u{e21d}";
pub const PIN: &str = "\u{e259}";
pub const PLAY: &str = "\u{e13c}";
pub const PLUS: &str = "\u{e13d}";
pub const SEARCH: &str = "\u{e151}";
pub const TEXT_WRAP: &str = "\u{e248}";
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
                ARROW_DOWN,
                ARROW_UP,
                CHECK,
                CHEVRON_DOWN,
                CHEVRON_RIGHT,
                CIRCLE,
                CODE,
                COPY,
                FILE,
                FILE_KEY,
                GLOBE,
                MENU,
                PANEL_LEFT_CLOSE,
                PANEL_LEFT_OPEN,
                PIN,
                PLAY,
                PLUS,
                SEARCH,
                TEXT_WRAP,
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
