//! Embedded [Lucide](https://lucide.dev) v1.86.0 icon font (`assets/lucide.ttf`).
//!
//! Codepoints correspond to Lucide v1.86.0's `codepoints.json` mapping (for example,
//! `send` = `"\u{e152}"`, `pin` = `"\u{e259}"`, `pin-off` = `"\u{e2b6}"`).

use eframe::egui::{
    self, FontData, FontFamily, RichText,
    epaint::text::{FontInsert, FontPriority, InsertFontFamily},
};
use std::sync::OnceLock;

const FONT_NAME: &str = "lucide";
const LUCIDE_TTF: &[u8] = include_bytes!("../assets/lucide.ttf");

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
pub const INBOX: &str = "\u{e0f7}";
pub const LAYOUT_LIST: &str = "\u{e1d9}";
pub const LIST: &str = "\u{e106}";
pub const MOON: &str = "\u{e11e}";
pub const PANEL_BOTTOM: &str = "\u{e42c}";
pub const PANEL_LEFT_CLOSE: &str = "\u{e21c}";
pub const PANEL_LEFT_OPEN: &str = "\u{e21d}";
pub const PANEL_RIGHT: &str = "\u{e431}";
pub const PIN: &str = "\u{e259}";
pub const PLUS: &str = "\u{e13d}";
pub const REFRESH_CW: &str = "\u{e145}";
pub const SAVE: &str = "\u{e14d}";
pub const SEARCH: &str = "\u{e151}";
pub const SEND: &str = "\u{e152}";
pub const SUN: &str = "\u{e178}";
pub const TEXT_WRAP: &str = "\u{e248}";
pub const VARIABLE: &str = "\u{e473}";
pub const X: &str = "\u{e1b2}";

pub fn family() -> FontFamily {
    static LUCIDE_FAMILY: OnceLock<FontFamily> = OnceLock::new();
    LUCIDE_FAMILY
        .get_or_init(|| FontFamily::Name(FONT_NAME.into()))
        .clone()
}

/// Register the embedded Lucide icon font on `ctx` once.
///
/// Safe to call before the first frame (e.g. on `eframe::CreationContext::egui_ctx`)
/// as well as inside a frame pass.
pub fn install(ctx: &egui::Context) {
    let marker = egui::Id::unique("posterman_lucide_installed");
    let already_queued = ctx.data_mut(|data| {
        if data.get_temp::<bool>(marker).unwrap_or(false) {
            true
        } else {
            data.insert_temp(marker, true);
            false
        }
    });
    if already_queued {
        return;
    }

    // `Ubuntu-Light` (the default proportional font) lacks arrows like `←`, `→`, and `↵`,
    // whereas bundled `Hack` includes them. Register `Hack` as a proportional fallback so UI
    // labels render arrows without relying on external system fonts.
    let mut defs = egui::FontDefinitions::default();
    if defs.font_data.contains_key("Hack") {
        let proportional = defs.families.entry(FontFamily::Proportional).or_default();
        if !proportional.iter().any(|name| name == "Hack") {
            let insert_at = proportional
                .iter()
                .position(|name| name == "Ubuntu-Light")
                .map_or(0, |idx| idx + 1);
            proportional.insert(insert_at, "Hack".to_owned());
        }
        ctx.set_fonts(defs);
    }

    ctx.add_font(FontInsert::new(
        FONT_NAME,
        FontData::from_static(LUCIDE_TTF),
        vec![
            InsertFontFamily {
                family: family(),
                priority: FontPriority::Highest,
            },
            InsertFontFamily {
                family: FontFamily::Proportional,
                priority: FontPriority::Lowest,
            },
        ],
    ));
    ctx.request_repaint();
}

/// Create [`RichText`] styled with the dedicated `"lucide"` font family when active.
pub fn rich(ctx: &egui::Context, icon: &str) -> RichText {
    let lucide_family = family();
    let has_family = ctx.fonts(|fonts| fonts.definitions().families.contains_key(&lucide_family));
    let text = RichText::new(icon);
    if has_family {
        text.family(lucide_family)
    } else {
        text
    }
}

/// Font for laying out or painting an icon at `size`.
///
/// Falls back to the proportional family (where the icon font is registered as a
/// lowest-priority fallback) while the dedicated family is not bound yet, e.g.
/// when [`install`] ran earlier in the same frame.
pub fn font(ctx: &egui::Context, size: f32) -> eframe::egui::FontId {
    let lucide_family = family();
    let has_family = ctx.fonts(|fonts| fonts.definitions().families.contains_key(&lucide_family));
    eframe::egui::FontId::new(
        size,
        if has_family {
            lucide_family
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
        install(&ctx);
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
                INBOX,
                LAYOUT_LIST,
                LIST,
                MOON,
                PANEL_BOTTOM,
                PANEL_LEFT_CLOSE,
                PANEL_LEFT_OPEN,
                PANEL_RIGHT,
                PIN,
                PLUS,
                REFRESH_CW,
                SAVE,
                SEARCH,
                SEND,
                SUN,
                TEXT_WRAP,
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
}
