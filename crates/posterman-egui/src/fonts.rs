//! Bundled UI typefaces, system monospace font discovery, and runtime `egui` font stacks.
//!
//! Interface chrome uses one of six curated bundled proportional fonts (`UiFontPreset`)
//! so metrics, punctuation, and arrow/icon fallbacks are guaranteed across platforms.
//! Editor and response views use bundled `Hack` by default or any installed monospace font.

use crate::icons;
use eframe::egui::{self, FontData, FontFamily, epaint::text::Blob};
use posterman_core::state::{FontPreferences, UiFontPreset};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, Once, OnceLock},
};

const USER_MONO_FONT_KEY: &str = "posterman_user_mono";
const MAX_CACHED_FONT_FILES: usize = 4;

/// Emoji-only fonts (such as `Noto Color Emoji` or `Apple Color Emoji`) often report
/// `monospaced = true` because emoji glyphs share a square advance width, and they map
/// ASCII `#`, `*`, and `0`–`9` (keycap bases) to un-tinted wide glyphs while falling back
/// to another font for letters. Exclude them from the editor font catalog and loader.
fn is_excluded_editor_family(lower_name: &str) -> bool {
    lower_name.contains("emoji")
}

const GEIST_TTF: &[u8] = include_bytes!("../assets/fonts/Geist-Regular.ttf");
const INTER_TTF: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.ttf");
const IBM_PLEX_SANS_TTF: &[u8] = include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf");
const NOTO_SANS_TTF: &[u8] = include_bytes!("../assets/fonts/NotoSans-Regular.ttf");
const PLUS_JAKARTA_SANS_TTF: &[u8] = include_bytes!("../assets/fonts/PlusJakartaSans-Regular.ttf");
const UBUNTU_TTF: &[u8] = include_bytes!("../assets/fonts/Ubuntu-Regular.ttf");

const fn ui_font_key(preset: UiFontPreset) -> &'static str {
    match preset {
        UiFontPreset::Geist => "posterman_ui_geist",
        UiFontPreset::Inter => "posterman_ui_inter",
        UiFontPreset::IbmPlexSans => "posterman_ui_ibm_plex",
        UiFontPreset::NotoSans => "posterman_ui_noto_sans",
        UiFontPreset::PlusJakartaSans => "posterman_ui_jakarta",
        UiFontPreset::Ubuntu => "posterman_ui_ubuntu",
    }
}

const fn ui_font_bytes(preset: UiFontPreset) -> &'static [u8] {
    match preset {
        UiFontPreset::Geist => GEIST_TTF,
        UiFontPreset::Inter => INTER_TTF,
        UiFontPreset::IbmPlexSans => IBM_PLEX_SANS_TTF,
        UiFontPreset::NotoSans => NOTO_SANS_TTF,
        UiFontPreset::PlusJakartaSans => PLUS_JAKARTA_SANS_TTF,
        UiFontPreset::Ubuntu => UBUNTU_TTF,
    }
}

/// Dedicated `egui::FontFamily` for rendering a specific [`UiFontPreset`] (e.g. on its own
/// selector pill in the Fonts dialog) regardless of which UI font is currently active.
pub fn ui_preset_family(preset: UiFontPreset) -> FontFamily {
    static FAMILIES: [OnceLock<FontFamily>; 6] = [
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
    ];
    let slot = match preset {
        UiFontPreset::Geist => 0,
        UiFontPreset::Inter => 1,
        UiFontPreset::IbmPlexSans => 2,
        UiFontPreset::NotoSans => 3,
        UiFontPreset::PlusJakartaSans => 4,
        UiFontPreset::Ubuntu => 5,
    };
    FAMILIES[slot]
        .get_or_init(|| FontFamily::Name(ui_font_key(preset).into()))
        .clone()
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct FontApplyResult {
    pub mono_missing: Option<String>,
}

impl FontApplyResult {
    pub fn warning_message(&self) -> Option<String> {
        self.mono_missing
            .as_ref()
            .map(|mono| format!("Could not load monospace font \"{mono}\"; using default."))
    }
}

/// A discovered system font family along with its precomputed ASCII-lowercase key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontFamilyEntry {
    pub name: String,
    pub lower: String,
}

/// Discovered system fonts for the editor monospace picker.
pub struct SystemFontCatalog {
    db: fontdb::Database,
    all_entries: Vec<FontFamilyEntry>,
    mono_entries: Vec<FontFamilyEntry>,
    /// Bounded LRU cache of recently loaded font files so toggling fonts does not
    /// repeatedly read or duplicate large `.ttc` files in memory.
    file_cache: Mutex<Vec<(PathBuf, Blob)>>,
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
            if is_excluded_editor_family(&key) {
                continue;
            }
            families
                .entry(key)
                .and_modify(|(_, is_mono)| *is_mono |= face.monospaced)
                .or_insert_with(|| (trimmed.to_owned(), face.monospaced));
        }

        let mut all_entries = Vec::with_capacity(families.len());
        let mut mono_entries = Vec::new();
        for (lower, (name, is_mono)) in families {
            let entry = FontFamilyEntry { name, lower };
            if is_mono {
                mono_entries.push(entry.clone());
            }
            all_entries.push(entry);
        }

        Self {
            db,
            all_entries,
            mono_entries,
            file_cache: Mutex::new(Vec::with_capacity(MAX_CACHED_FONT_FILES)),
        }
    }

    pub fn all_entries(&self) -> &[FontFamilyEntry] {
        &self.all_entries
    }

    pub fn mono_entries(&self) -> &[FontFamilyEntry] {
        &self.mono_entries
    }

    fn load_file_blob(&self, path: &Path) -> Option<Blob> {
        {
            let mut cache = self
                .file_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(pos) = cache
                .iter()
                .position(|(cached_path, _)| cached_path == path)
            {
                let entry = cache.remove(pos);
                let blob = Arc::clone(&entry.1);
                cache.push(entry);
                return Some(blob);
            }
        }

        let bytes = fs::read(path).ok()?;
        let blob: Blob = Arc::new(bytes);

        let mut cache = self
            .file_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(pos) = cache
            .iter()
            .position(|(cached_path, _)| cached_path == path)
        {
            return Some(Arc::clone(&cache[pos].1));
        }
        if cache.len() >= MAX_CACHED_FONT_FILES {
            cache.remove(0);
        }
        cache.push((path.to_path_buf(), Arc::clone(&blob)));
        Some(blob)
    }

    /// Resolve `family` to shared [`FontData`], preferring Regular/Normal weight and style.
    pub fn load_family(&self, family: &str) -> Option<FontData> {
        if is_excluded_editor_family(&family.trim().to_ascii_lowercase()) {
            return None;
        }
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
        let blob: Blob = match source {
            fontdb::Source::Binary(data) | fontdb::Source::SharedFile(_, data) => Arc::clone(&data),
            fontdb::Source::File(path) => self.load_file_blob(&path)?,
        };
        Some(FontData::from_blob(blob, face_index))
    }
}

static CATALOG: OnceLock<SystemFontCatalog> = OnceLock::new();
static CATALOG_SYNC: (Mutex<Option<Vec<egui::Context>>>, Condvar) =
    (Mutex::new(Some(Vec::new())), Condvar::new());
static CATALOG_SPAWN: Once = Once::new();

fn waiter_marker_id() -> egui::Id {
    egui::Id::unique("posterman_font_catalog_waiter")
}

/// Return the cached system font catalog if ready; otherwise start scanning on a
/// background thread and request a repaint on `ctx` once finished.
pub fn poll_system_catalog(ctx: &egui::Context) -> Option<&'static SystemFontCatalog> {
    if let Some(catalog) = CATALOG.get() {
        return Some(catalog);
    }

    let already_registered = ctx.data_mut(|data| {
        if data.get_temp::<bool>(waiter_marker_id()).unwrap_or(false) {
            true
        } else {
            data.insert_temp(waiter_marker_id(), true);
            false
        }
    });

    if !already_registered {
        let (lock, _) = &CATALOG_SYNC;
        let mut guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match guard.as_mut() {
            Some(waiters) => waiters.push(ctx.clone()),
            None => return CATALOG.get(),
        }
    }

    CATALOG_SPAWN.call_once(|| {
        let scan = || {
            let catalog = SystemFontCatalog::load();
            let _ = CATALOG.set(catalog);
            let (lock, cvar) = &CATALOG_SYNC;
            let waiters = lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();
            cvar.notify_all();
            if let Some(waiters) = waiters {
                for waiter in waiters {
                    waiter.request_repaint();
                }
            }
        };
        if std::thread::Builder::new()
            .name("posterman-font-scan".into())
            .spawn(scan)
            .is_err()
        {
            scan();
        }
    });

    CATALOG.get()
}

#[cfg(test)]
pub fn wait_for_system_catalog(ctx: &egui::Context) -> &'static SystemFontCatalog {
    if let Some(catalog) = poll_system_catalog(ctx) {
        return catalog;
    }
    let (lock, cvar) = &CATALOG_SYNC;
    let mut guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    while guard.is_some() {
        guard = cvar
            .wait(guard)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
    CATALOG.get().expect("system font catalog initialized")
}

fn revision_id() -> egui::Id {
    egui::Id::unique("posterman_font_revision")
}

/// Monotonic counter incremented every time [`apply`] replaces `ctx`'s font definitions.
pub fn revision(ctx: &egui::Context) -> u64 {
    ctx.data(|data| data.get_temp::<u64>(revision_id()).unwrap_or(0))
}

#[cfg(test)]
pub fn apply_default(ctx: &egui::Context) {
    let _ = apply(ctx, &FontPreferences::default(), None);
}

/// Rebuild and install `egui::FontDefinitions` for `prefs` while preserving all six
/// bundled UI preset families, arrow/symbol fallbacks, and Lucide icons.
pub fn apply(
    ctx: &egui::Context,
    prefs: &FontPreferences,
    catalog: Option<&SystemFontCatalog>,
) -> FontApplyResult {
    let mut result = FontApplyResult::default();
    let mut defs = egui::FontDefinitions::default();
    let has_hack = defs.font_data.contains_key("Hack");

    defs.font_data.insert(
        icons::FONT_NAME.to_owned(),
        Arc::new(FontData::from_static(icons::LUCIDE_TTF)),
    );
    defs.families
        .insert(icons::family(), vec![icons::FONT_NAME.to_owned()]);

    for preset in UiFontPreset::ALL {
        let key = ui_font_key(preset);
        defs.font_data.insert(
            key.to_owned(),
            Arc::new(FontData::from_static(ui_font_bytes(preset))),
        );
        let mut stack = vec![key.to_owned()];
        if has_hack {
            stack.push("Hack".to_owned());
        }
        stack.push(icons::FONT_NAME.to_owned());
        defs.families.insert(ui_preset_family(preset), stack);
    }

    // Set the active bundled UI font at the top of Proportional, followed by `Hack`
    // so arrows like `←`, `→`, and `↵` always resolve cleanly, then egui's built-in
    // emoji/symbol fallbacks and Lucide icons at the tail.
    let active_ui_key = ui_font_key(prefs.ui_font);
    let proportional = defs.families.entry(FontFamily::Proportional).or_default();
    if has_hack && !proportional.iter().any(|name| name == "Hack") {
        proportional.insert(0, "Hack".to_owned());
    }
    proportional.insert(0, active_ui_key.to_owned());
    proportional.push(icons::FONT_NAME.to_owned());

    if let Some(mono_family) = prefs.mono_family.as_deref() {
        if let Some(data) = catalog.and_then(|cat| cat.load_family(mono_family)) {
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
    use eframe::egui::FontId;

    #[test]
    fn all_bundled_ui_presets_resolve_ui_glyphs_arrows_and_lucide_icons() {
        for preset in UiFontPreset::ALL {
            let ctx = egui::Context::default();
            let prefs = FontPreferences {
                ui_font: preset,
                ..FontPreferences::default()
            };
            let report = apply(&ctx, &prefs, None);
            assert_eq!(report, FontApplyResult::default());

            ctx.run_ui(egui::RawInput::default(), |_| {})
                .textures_delta
                .clear();

            let prop = FontId::proportional(13.5);
            let preset_font = FontId::new(12.5, ui_preset_family(preset));
            ctx.fonts_mut(|fonts| {
                assert!(
                    fonts.has_glyphs(&prop, "Workspace · Headers (3) … − + 200 OK ← → ↵"),
                    "missing UI or arrow glyphs for {preset:?}"
                );
                assert!(
                    fonts.has_glyphs(&prop, icons::SEND),
                    "missing Lucide fallback for {preset:?}"
                );
                assert!(
                    fonts.has_glyphs(&preset_font, preset.label()),
                    "missing label glyphs in dedicated family for {preset:?}"
                );
            });
        }
    }

    #[test]
    fn apply_bumps_revision_and_reports_missing_monospace_font() {
        let ctx = egui::Context::default();
        assert_eq!(revision(&ctx), 0);

        apply_default(&ctx);
        assert_eq!(revision(&ctx), 1);

        let missing_prefs = FontPreferences {
            ui_font: UiFontPreset::Inter,
            mono_family: Some("Nonexistent Mono 12345".into()),
            ..FontPreferences::default()
        };
        let empty = SystemFontCatalog::from_database(fontdb::Database::new());
        let report = apply(&ctx, &missing_prefs, Some(&empty));
        assert_eq!(
            report.mono_missing.as_deref(),
            Some("Nonexistent Mono 12345")
        );
        assert_eq!(
            report.warning_message().as_deref(),
            Some("Could not load monospace font \"Nonexistent Mono 12345\"; using default.")
        );
        assert_eq!(revision(&ctx), 2);
    }

    #[test]
    fn catalog_loads_embedded_font_shares_blob_and_applies_to_monospace() {
        let mut db = fontdb::Database::new();
        db.load_font_data(icons::LUCIDE_TTF.to_vec());
        let catalog = SystemFontCatalog::from_database(db);
        assert!(!catalog.all_entries().is_empty());

        let family = catalog.all_entries()[0].name.clone();
        let d1 = catalog.load_family(&family).expect("first load");
        let d2 = catalog.load_family(&family).expect("second load");
        assert!(Arc::ptr_eq(&d1.font, &d2.font));

        let ctx = egui::Context::default();
        let prefs = FontPreferences {
            ui_font: UiFontPreset::PlusJakartaSans,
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
                Some("posterman_ui_jakarta")
            );
            assert_eq!(
                defs.families[&FontFamily::Monospace]
                    .first()
                    .map(String::as_str),
                Some(USER_MONO_FONT_KEY)
            );
        });
    }

    #[test]
    fn catalog_file_cache_shares_blob_and_evicts_oldest() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for idx in 0..=MAX_CACHED_FONT_FILES {
            let path = dir.path().join(format!("font_{idx}.ttf"));
            fs::write(&path, icons::LUCIDE_TTF).unwrap();
            paths.push(path);
        }

        let catalog = SystemFontCatalog::from_database(fontdb::Database::new());
        let first_a = catalog.load_file_blob(&paths[0]).unwrap();
        let first_b = catalog.load_file_blob(&paths[0]).unwrap();
        assert!(Arc::ptr_eq(&first_a, &first_b));

        for path in &paths[1..] {
            let _ = catalog.load_file_blob(path).unwrap();
        }
        let cache = catalog.file_cache.lock().unwrap();
        assert_eq!(cache.len(), MAX_CACHED_FONT_FILES);
        assert!(!cache.iter().any(|(p, _)| p == &paths[0]));
    }

    #[test]
    fn emoji_families_are_excluded_from_editor_fonts() {
        assert!(is_excluded_editor_family("noto color emoji"));
        assert!(is_excluded_editor_family("apple color emoji"));
        assert!(is_excluded_editor_family("segoe ui emoji"));
        assert!(!is_excluded_editor_family("liberation mono"));
        assert!(!is_excluded_editor_family("jetbrains mono"));

        let catalog = SystemFontCatalog::from_database(fontdb::Database::new());
        assert!(catalog.load_family("Noto Color Emoji").is_none());
    }
}
