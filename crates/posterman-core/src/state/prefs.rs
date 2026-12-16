use serde::{Deserialize, Serialize};

pub const DEFAULT_EDITOR_FONT_SIZE: f32 = 13.5;
pub const MIN_EDITOR_FONT_SIZE: f32 = 10.0;
pub const MAX_EDITOR_FONT_SIZE: f32 = 28.0;

pub fn clamp_editor_font_size(size: f32) -> f32 {
    if !size.is_finite() {
        return DEFAULT_EDITOR_FONT_SIZE;
    }
    ((size * 2.0).round() / 2.0).clamp(MIN_EDITOR_FONT_SIZE, MAX_EDITOR_FONT_SIZE)
}

/// Curated bundled proportional fonts for Posterman's interface chrome.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UiFontPreset {
    #[default]
    Geist,
    Inter,
    IbmPlexSans,
    NotoSans,
    PlusJakartaSans,
    Ubuntu,
}

impl UiFontPreset {
    pub const ALL: [Self; 6] = [
        Self::Geist,
        Self::Inter,
        Self::IbmPlexSans,
        Self::NotoSans,
        Self::PlusJakartaSans,
        Self::Ubuntu,
    ];

    /// Short display label shown in the Fonts dialog selector grid.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Geist => "Geist",
            Self::Inter => "Inter",
            Self::IbmPlexSans => "IBM Plex",
            Self::NotoSans => "Noto Sans",
            Self::PlusJakartaSans => "Jakarta",
            Self::Ubuntu => "Ubuntu",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontPreferences {
    pub ui_font: UiFontPreset,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mono_family: Option<String>,
    pub editor_font_size: f32,
}

impl Default for FontPreferences {
    fn default() -> Self {
        Self {
            ui_font: UiFontPreset::default(),
            mono_family: None,
            editor_font_size: DEFAULT_EDITOR_FONT_SIZE,
        }
    }
}

impl FontPreferences {
    pub fn sanitized(mut self) -> Self {
        self.mono_family = self
            .mono_family
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        self.editor_font_size = clamp_editor_font_size(self.editor_font_size);
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitPreference {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EditorModePreference {
    #[default]
    Cards,
    Raw,
}

/// User-level UI preferences persisted in `state.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPreferences {
    pub dark: bool,
    pub split: SplitPreference,
    pub sidebar_open: bool,
    pub editor_mode: EditorModePreference,
    pub editor_word_wrap: bool,
    pub fonts: FontPreferences,
}

impl UiPreferences {
    pub fn sanitized(mut self) -> Self {
        self.fonts = self.fonts.sanitized();
        self
    }
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            dark: true,
            split: SplitPreference::Horizontal,
            sidebar_open: true,
            editor_mode: EditorModePreference::Cards,
            editor_word_wrap: false,
            fonts: FontPreferences::default(),
        }
    }
}
