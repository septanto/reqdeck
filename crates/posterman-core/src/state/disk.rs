use super::{PinnedRequest, UiPreferences};
use crate::{fs_safe, parser::UNNAMED_REQUEST};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
};

const STATE_VERSION: u64 = 1;
const MAX_STATE_BYTES: u64 = 4 * 1024 * 1024;

/// Resolve the default OS user-local state file (`state.json`) outside any workspace.
pub fn default_storage_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        for var in ["LOCALAPPDATA", "APPDATA"] {
            if let Some(dir) = env::var_os(var)
                && !dir.is_empty()
            {
                return Some(PathBuf::from(dir).join("posterman").join("state.json"));
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        if let Some(dir) = env::var_os("XDG_STATE_HOME")
            && !dir.is_empty()
        {
            let path = PathBuf::from(dir);
            if path.is_absolute() {
                return Some(path.join("posterman").join("state.json"));
            }
        }
        if let Some(home) = env::var_os("HOME")
            && !home.is_empty()
        {
            return Some(
                PathBuf::from(home)
                    .join(".local")
                    .join("state")
                    .join("posterman")
                    .join("state.json"),
            );
        }
        None
    }
}

#[derive(Default)]
pub(super) struct DiskState {
    pub(super) last_workspace: Option<PathBuf>,
    pub(super) ui: UiPreferences,
    pub(super) workspaces: BTreeMap<String, Vec<PinnedRequest>>,
    pub(super) trusted_workspaces: BTreeSet<String>,
}

pub(super) fn workspace_key(root: &Path) -> String {
    root.to_string_lossy().into_owned()
}

#[derive(Deserialize)]
struct VersionHeader {
    version: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct StateFileV1 {
    version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_workspace: Option<String>,
    #[serde(default)]
    ui: UiPreferences,
    #[serde(default)]
    workspaces: BTreeMap<String, WorkspacePinsV1>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    trusted_workspaces: BTreeSet<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct WorkspacePinsV1 {
    #[serde(default)]
    pins: Vec<RawPinV1>,
}

#[derive(Default, Serialize, Deserialize)]
struct RawPinV1 {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    block_index: Option<usize>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
}

impl RawPinV1 {
    fn into_pin(self) -> Option<PinnedRequest> {
        let path = fs_safe::decode_posix_relative(self.path.as_deref()?)?;
        let block_index = self.block_index?;
        let name = self
            .name
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| UNNAMED_REQUEST.to_owned());
        let method = self.method.filter(|s| !s.is_empty());
        let url = self.url.filter(|s| !s.is_empty());
        Some(PinnedRequest {
            path,
            block_index,
            name,
            method,
            url,
        })
    }

    fn from_pin(pin: &PinnedRequest) -> Option<Self> {
        let path = fs_safe::encode_posix_relative(&pin.path)?;
        Some(Self {
            path: Some(path),
            block_index: Some(pin.block_index),
            name: Some(pin.name.clone()),
            method: pin.method.clone(),
            url: pin.url.clone(),
        })
    }
}

pub(super) enum LoadOutcome {
    Missing,
    Loaded(DiskState),
    /// Unparseable JSON or malformed v1 structure; safe to replace on next save.
    Corrupt(String),
}

pub(super) fn load_disk_state(path: &Path) -> Result<LoadOutcome> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LoadOutcome::Missing);
        }
        Err(error) => return Err(error).context("Could not inspect state file"),
    };
    if !metadata.is_file() || metadata.len() > MAX_STATE_BYTES {
        bail!("State file is not a regular file within size limits");
    }
    let bytes = fs_safe::read_bytes_bounded(path, MAX_STATE_BYTES, "State file", "4 MiB limit")?;
    let header: VersionHeader = match serde_json::from_slice(&bytes) {
        Ok(header) => header,
        Err(error) => {
            return Ok(LoadOutcome::Corrupt(format!(
                "State file is not valid JSON: {error}"
            )));
        }
    };
    let Some(version) = header.version else {
        return Ok(LoadOutcome::Corrupt("State file is missing version".into()));
    };
    if version != STATE_VERSION {
        bail!("Unsupported state file version: {version}");
    }
    let raw: StateFileV1 = match serde_json::from_slice(&bytes) {
        Ok(raw) => raw,
        Err(error) => {
            return Ok(LoadOutcome::Corrupt(format!(
                "State file structure is invalid: {error}"
            )));
        }
    };

    let last_workspace = raw
        .last_workspace
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    let mut workspaces = BTreeMap::new();
    for (ws_key, ws_pins) in raw.workspaces {
        let mut seen = BTreeSet::new();
        let mut pins = Vec::new();
        for item in ws_pins.pins {
            let Some(pin) = item.into_pin() else {
                continue;
            };
            if seen.insert((pin.path.clone(), pin.block_index)) {
                pins.push(pin);
            }
        }
        if !pins.is_empty() {
            workspaces.insert(ws_key, pins);
        }
    }

    let trusted_workspaces: BTreeSet<String> = raw
        .trusted_workspaces
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();

    Ok(LoadOutcome::Loaded(DiskState {
        last_workspace,
        ui: raw.ui.sanitized(),
        workspaces,
        trusted_workspaces,
    }))
}

pub(super) fn save_disk_state(path: &Path, state: &DiskState) -> Result<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent).context("Could not create Posterman state directory")?;

    let mut workspaces = BTreeMap::new();
    for (ws_key, pins) in &state.workspaces {
        let encoded_pins: Vec<RawPinV1> = pins.iter().filter_map(RawPinV1::from_pin).collect();
        if !encoded_pins.is_empty() {
            workspaces.insert(ws_key.clone(), WorkspacePinsV1 { pins: encoded_pins });
        }
    }

    let file = StateFileV1 {
        version: STATE_VERSION,
        last_workspace: state
            .last_workspace
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned()),
        ui: state.ui.clone(),
        workspaces,
        trusted_workspaces: state.trusted_workspaces.clone(),
    };

    let bytes = serde_json::to_vec_pretty(&file).context("Could not serialize state JSON")?;
    fs_safe::write_atomic(path, &bytes, false).context("Could not replace state file")
}
