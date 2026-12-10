//! System font discovery and runtime font configuration for `egui`.
//!
//! Manages Posterman's proportional (main UI), monospace (editor/response),
//! and embedded Lucide icon font stacks in one place so fonts can be swapped
//! live without losing icon or arrow fallbacks.

use crate::icons;
use eframe::egui::{self, FontData, FontFamily, epaint::text::Blob};
use posterman_core::state::FontPreferences;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, Once, OnceLock},
};

const USER_MAIN_FONT_KEY: &str = "posterman_user_main";
const USER_MONO_FONT_KEY: &str = "posterman_user_mono";
const MAX_CACHED_FONT_FILES: usize = 4;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct FontApplyResult {
    pub main_missing: Option<String>,
    pub mono_missing: Option<String>,
}

impl FontApplyResult {
    pub fn warning_message(&self) -> Option<String> {
        match (&self.main_missing, &self.mono_missing) {
            (Some(main), Some(mono)) => Some(format!(
                "Could not load system fonts \"{main}\" and \"{mono}\"; using defaults."
            )),
            (Some(main), None) => Some(format!(
                "Could not load system font \"{main}\"; using default."
            )),
            (None, Some(mono)) => Some(format!(
                "Could not load monospace font \"{mono}\"; using default."
            )),
            (None, None) => None,
        }
    }
}

/// A discovered system font family along with its precomputed ASCII-lowercase key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontFamilyEntry {
    pub name: String,
    pub lower: String,
}

/// Discovered system fonts grouped for main and monospace pickers.
pub struct SystemFontCatalog {
    db: fontdb::Database,
    all_entries: Vec<FontFamilyEntry>,
    mono_entries: Vec<FontFamilyEntry>,
    /// Bounded LRU cache of recently loaded font files so sharing a `.ttc` across
    /// main/mono or toggling one font does not re-read or duplicate large font files.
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
            };
            let key = trimmed.to_ascii_lowercase();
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

/// Install the bundled default fonts + Lucide icons without scanning system fonts.
pub fn apply_default(ctx: &egui::Context) {
    let _ = apply(ctx, &FontPreferences::default(), None);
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
        if let Some(data) = catalog.and_then(|cat| cat.load_family(main_family)) {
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
        let has_lucide =
            ctx.fonts(|fonts| fonts.definitions().families.contains_key(&icons::family()));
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
        assert_eq!(
            report.warning_message().as_deref(),
            Some(
                "Could not load system fonts \"Nonexistent Font 12345\" and \"Nonexistent Mono 12345\"; using defaults."
            )
        );
        assert_eq!(revision(&ctx), 2);
    }

    #[test]
    fn warning_message_formats_single_and_combined_missing_fonts() {
        assert_eq!(FontApplyResult::default().warning_message(), None);
        assert_eq!(
            FontApplyResult {
                main_missing: Some("Inter".into()),
                mono_missing: None,
            }
            .warning_message()
            .as_deref(),
            Some("Could not load system font \"Inter\"; using default.")
        );
        assert_eq!(
            FontApplyResult {
                main_missing: None,
                mono_missing: Some("Fira Code".into()),
            }
            .warning_message()
            .as_deref(),
            Some("Could not load monospace font \"Fira Code\"; using default.")
        );
    }

    #[test]
    fn catalog_loads_embedded_font_shares_blob_and_applies_to_families() {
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
}
