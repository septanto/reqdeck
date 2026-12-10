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

fn default_editor_font_size() -> f32 {
    DEFAULT_EDITOR_FONT_SIZE
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FontPreferences {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mono_family: Option<String>,
    #[serde(default = "default_editor_font_size")]
    pub editor_font_size: f32,
}

impl Default for FontPreferences {
    fn default() -> Self {
        Self {
            main_family: None,
            mono_family: None,
            editor_font_size: DEFAULT_EDITOR_FONT_SIZE,
        }
    }
}

impl FontPreferences {
    pub fn sanitized(mut self) -> Self {
        self.main_family = self
            .main_family
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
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

fn default_true() -> bool {
    true
}

/// Basic user-level UI preferences persisted in `state.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiPreferences {
    #[serde(default = "default_true")]
    pub dark: bool,
    #[serde(default)]
    pub split: SplitPreference,
    #[serde(default = "default_true")]
    pub sidebar_open: bool,
    #[serde(default)]
    pub editor_mode: EditorModePreference,
    #[serde(default)]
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
            fonts: FontPreferences::default(),
        }
    }
}
