use serde::{Deserialize, Serialize};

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

fn deserialize_or_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(T::deserialize(deserializer).unwrap_or_default())
}

/// Basic user-level UI preferences persisted in `state.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiPreferences {
    #[serde(default = "default_true")]
    pub dark: bool,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub split: SplitPreference,
    #[serde(default = "default_true")]
    pub sidebar_open: bool,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub editor_mode: EditorModePreference,
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            dark: true,
            split: SplitPreference::Horizontal,
            sidebar_open: true,
            editor_mode: EditorModePreference::Cards,
        }
    }
}
