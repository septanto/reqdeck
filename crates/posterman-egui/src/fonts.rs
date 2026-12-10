//! System font discovery and runtime font configuration for `egui`.
//!
//! Manages Posterman's proportional (main UI), monospace (editor/response),
//! and embedded Lucide icon font stacks in one place so fonts can be swapped
//! live without losing icon or arrow fallbacks.

use crate::icons;
use eframe::egui::{self, FontData, FontFamily};
use posterman_core::state::FontPreferences;
use std::{
    collections::BTreeMap,
    fs,
    sync::{Arc, OnceLock},
};

const USER_MAIN_FONT_KEY: &str = "posterman_user_main";
const USER_MONO_FONT_KEY: &str = "posterman_user_mono";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct FontApplyResult {
    pub main_missing: Option<String>,
    pub mono_missing: Option<String>,
}

/// Discovered system fonts grouped for main and monospace pickers.
pub struct SystemFontCatalog {
    db: fontdb::Database,
    all_families: Vec<String>,
    mono_families: Vec<String>,
}

impl SystemFontCatalog {
    /// Scan the operating system's installed fonts.
    pub fn load() -> Self {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        Self::from_database(db)
    }

    pub(crate) fn from_database(db: fontdb::Database) -> Self {
        // Key by lowercase name so duplicate casings collapse to one entry.
        let mut families: BTreeMap<String, (String, bool)> = BTreeMap::new();
        for face in db.faces() {
            let Some((name, _)) = face.families.first() else {
                continue;
            };
            let trimmed = name.trim();
            if trimmed.is_empty() {
                continue;
            }
            let key = trimmed.to_ascii_lowercase();
            families
                .entry(key)
                .and_modify(|(_, is_mono)| *is_mono |= face.monospaced)
                .or_insert_with(|| (trimmed.to_owned(), face.monospaced));
        }

        let mut all_families = Vec::with_capacity(families.len());
        let mut mono_families = Vec::new();
        for (_, (name, is_mono)) in families {
            if is_mono {
                mono_families.push(name.clone());
            }
            all_families.push(name);
        }

        Self {
            db,
            all_families,
            mono_families,
        }
    }

    pub fn all_families(&self) -> &[String] {
        &self.all_families
    }

    pub fn mono_families(&self) -> &[String] {
        &self.mono_families
    }

    /// Load font file bytes and TTC face index for `family`, preferring Regular/Normal.
    pub fn load_family(&self, family: &str) -> Option<(Vec<u8>, u32)> {
        let id = self
            .db
            .query(&fontdb::Query {
                families: &[fontdb::Family::Name(family)],
                weight: fontdb::Weight::NORMAL,
                stretch: fontdb::Stretch::Normal,
                style: fontdb::Style::Normal,
            })
            .or_else(|| {
                self.db.faces().find_map(|face| {
                    face.families
                        .iter()
                        .any(|(name, _)| name.eq_ignore_ascii_case(family))
                        .then_some(face.id)
                })
            })?;

        let (source, face_index) = self.db.face_source(id)?;
        let bytes = match source {
            fontdb::Source::Binary(data) | fontdb::Source::SharedFile(_, data) => {
                (*data).as_ref().to_vec()
            }
            fontdb::Source::File(path) => fs::read(path).ok()?,
        };
        Some((bytes, face_index))
    }
}

/// Process-wide lazily scanned system font catalog.
pub fn system_catalog() -> &'static SystemFontCatalog {
    static CATALOG: OnceLock<SystemFontCatalog> = OnceLock::new();
    CATALOG.get_or_init(SystemFontCatalog::load)
}

fn revision_id() -> egui::Id {
    egui::Id::unique("posterman_font_revision")
}

/// Monotonic counter incremented every time [`apply`] replaces `ctx`'s font definitions.
pub fn revision(ctx: &egui::Context) -> u64 {
    ctx.data(|data| data.get_temp::<u64>(revision_id()).unwrap_or(0))
}

/// Install the bundled default fonts + Lucide icons without scanning system fonts.
#[cfg(test)]
pub fn apply_default(ctx: &egui::Context) {
    let _ = apply(ctx, &FontPreferences::default(), None);
}

/// Apply `prefs` onto `ctx`, lazily scanning system fonts only when a custom family is set.
pub fn apply_with_system_catalog(
    ctx: &egui::Context,
    prefs: &FontPreferences,
) -> FontApplyResult {
    let catalog = if prefs.main_family.is_some() || prefs.mono_family.is_some() {
        Some(system_catalog())
    } else {
        None
    };
    apply(ctx, prefs, catalog)
}

/// Rebuild and install `egui::FontDefinitions` for `prefs` while preserving Lucide icons
/// and bundled arrow/symbol fallbacks.
pub fn apply(
    ctx: &egui::Context,
    prefs: &FontPreferences,
    catalog: Option<&SystemFontCatalog>,
) -> FontApplyResult {
    let mut result = FontApplyResult::default();
    let mut defs = egui::FontDefinitions::default();

    // `Ubuntu-Light` (the default proportional font) lacks arrows like `←`, `→`, and `↵`,
    // whereas bundled `Hack` includes them. Keep `Hack` as a proportional fallback so UI
    // labels always render arrows regardless of the chosen system font.
    if defs.font_data.contains_key("Hack") {
        let proportional = defs.families.entry(FontFamily::Proportional).or_default();
        if !proportional.iter().any(|name| name == "Hack") {
            let insert_at = proportional
                .iter()
                .position(|name| name == "Ubuntu-Light")
                .map_or(0, |idx| idx + 1);
            proportional.insert(insert_at, "Hack".to_owned());
        }
    }

    if let Some(main_family) = prefs.main_family.as_deref() {
        if let Some((bytes, index)) = catalog.and_then(|cat| cat.load_family(main_family)) {
            let mut data = FontData::from_owned(bytes);
            data.index = index;
            defs.font_data
                .insert(USER_MAIN_FONT_KEY.to_owned(), Arc::new(data));
            defs.families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, USER_MAIN_FONT_KEY.to_owned());
        } else {
            result.main_missing = Some(main_family.to_owned());
        }
    }

    if let Some(mono_family) = prefs.mono_family.as_deref() {
        if let Some((bytes, index)) = catalog.and_then(|cat| cat.load_family(mono_family)) {
            let mut data = FontData::from_owned(bytes);
            data.index = index;
            defs.font_data
                .insert(USER_MONO_FONT_KEY.to_owned(), Arc::new(data));
            defs.families
                .entry(FontFamily::Monospace)
                .or_default()
                .insert(0, USER_MONO_FONT_KEY.to_owned());
        } else {
            result.mono_missing = Some(mono_family.to_owned());
        }
    }

    defs.font_data.insert(
        icons::FONT_NAME.to_owned(),
        Arc::new(FontData::from_static(icons::LUCIDE_TTF)),
    );
    defs.families
        .insert(icons::family(), vec![icons::FONT_NAME.to_owned()]);
    defs.families
        .entry(FontFamily::Proportional)
        .or_default()
        .push(icons::FONT_NAME.to_owned());

    ctx.set_fonts(defs);
    ctx.data_mut(|data| {
        let next = data.get_temp::<u64>(revision_id()).unwrap_or(0) + 1;
        data.insert_temp(revision_id(), next);
    });
    ctx.request_repaint();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_bumps_revision_and_preserves_lucide_family() {
        let ctx = egui::Context::default();
        assert_eq!(revision(&ctx), 0);

        apply_default(&ctx);
        assert_eq!(revision(&ctx), 1);

        ctx.run_ui(egui::RawInput::default(), |_| {})
            .textures_delta
            .clear();
        let has_lucide = ctx.fonts(|fonts| {
            fonts
                .definitions()
                .families
                .contains_key(&icons::family())
        });
        assert!(has_lucide);

        let missing_prefs = FontPreferences {
            main_family: Some("Nonexistent Font 12345".into()),
            mono_family: Some("Nonexistent Mono 12345".into()),
            ..FontPreferences::default()
        };
        let empty = SystemFontCatalog::from_database(fontdb::Database::new());
        let report = apply(&ctx, &missing_prefs, Some(&empty));
        assert_eq!(
            report.main_missing.as_deref(),
            Some("Nonexistent Font 12345")
        );
        assert_eq!(
            report.mono_missing.as_deref(),
            Some("Nonexistent Mono 12345")
        );
        assert_eq!(revision(&ctx), 2);
    }

    #[test]
    fn catalog_loads_embedded_font_and_applies_to_families() {
        let mut db = fontdb::Database::new();
        db.load_font_data(icons::LUCIDE_TTF.to_vec());
        let catalog = SystemFontCatalog::from_database(db);
        assert!(!catalog.all_families().is_empty());

        let family = catalog.all_families()[0].clone();
        let ctx = egui::Context::default();
        let prefs = FontPreferences {
            main_family: Some(family.clone()),
            mono_family: Some(family),
            ..FontPreferences::default()
        };
        let report = apply(&ctx, &prefs, Some(&catalog));
        assert_eq!(report, FontApplyResult::default());

        ctx.run_ui(egui::RawInput::default(), |_| {})
            .textures_delta
            .clear();
        ctx.fonts(|fonts| {
            let defs = fonts.definitions();
            assert_eq!(
                defs.families[&FontFamily::Proportional]
                    .first()
                    .map(String::as_str),
                Some(USER_MAIN_FONT_KEY)
            );
            assert_eq!(
                defs.families[&FontFamily::Monospace]
                    .first()
                    .map(String::as_str),
                Some(USER_MONO_FONT_KEY)
            );
            assert_eq!(
                defs.families[&FontFamily::Proportional]
                    .last()
                    .map(String::as_str),
                Some(icons::FONT_NAME)
            );
        });
    }
}
