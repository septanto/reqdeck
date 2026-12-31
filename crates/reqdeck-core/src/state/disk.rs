use super::{PinnedRequest, UiPreferences};
use crate::{
    fs_safe,
    parser::{RequestTarget, UNNAMED_REQUEST},
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
};

const MAX_STATE_BYTES: u64 = 4 * 1024 * 1024;

/// Resolve the default OS user-local state file (`state.json`) outside any workspace.
pub fn default_storage_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        for var in ["LOCALAPPDATA", "APPDATA"] {
            if let Some(dir) = env::var_os(var)
                && !dir.is_empty()
            {
                return Some(PathBuf::from(dir).join("reqdeck").join("state.json"));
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
                return Some(path.join("reqdeck").join("state.json"));
            }
        }
        if let Some(home) = env::var_os("HOME")
            && !home.is_empty()
        {
            return Some(
                PathBuf::from(home)
                    .join(".local")
                    .join("state")
                    .join("reqdeck")
                    .join("state.json"),
            );
        }
        None
    }
}

#[derive(Clone, Default)]
pub(super) struct WorkspaceDiskState {
    pub(super) pins: Vec<PinnedRequest>,
    pub(super) last_env: Option<PathBuf>,
    pub(super) last_request: Option<RequestTarget>,
}

impl WorkspaceDiskState {
    pub(super) fn is_empty(&self) -> bool {
        self.pins.is_empty() && self.last_env.is_none() && self.last_request.is_none()
    }
}

#[derive(Clone, Default)]
pub(super) struct DiskState {
    pub(super) last_workspace: Option<PathBuf>,
    pub(super) ui: UiPreferences,
    pub(super) workspaces: BTreeMap<String, WorkspaceDiskState>,
    pub(super) trusted_workspaces: BTreeSet<String>,
}

pub(super) fn canonicalize_workspace_root(root: &Path) -> PathBuf {
    fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

pub(super) fn workspace_key(root: &Path) -> String {
    root.to_string_lossy().into_owned()
}

#[derive(Serialize, Deserialize)]
struct StateFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_workspace: Option<String>,
    #[serde(default)]
    ui: UiPreferences,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    workspaces: BTreeMap<String, WorkspaceState>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    trusted_workspaces: BTreeSet<String>,
}

fn decode_env_path(raw: &str) -> Option<PathBuf> {
    let path = fs_safe::decode_posix_relative(raw)?;
    crate::env::is_env_file_path(&path).then_some(path)
}

fn encode_env_path(path: &Path) -> Option<String> {
    crate::env::is_env_file_path(path)
        .then(|| fs_safe::encode_posix_relative(path))
        .flatten()
}

#[derive(Default, Serialize, Deserialize)]
struct WorkspaceState {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pins: Vec<RawPin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_request: Option<RawLastRequest>,
}

#[derive(Serialize, Deserialize)]
struct RawLastRequest {
    path: String,
    block_index: usize,
    #[serde(default)]
    line: usize,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
}

impl RawLastRequest {
    fn into_target(self) -> Option<RequestTarget> {
        let path = fs_safe::decode_posix_relative(&self.path)?;
        let name = if self.name.is_empty() {
            UNNAMED_REQUEST.to_owned()
        } else {
            self.name
        };
        Some(RequestTarget {
            path,
            block_index: self.block_index,
            line: self.line,
            name,
            request_id: self.request_id.filter(|s| !s.is_empty()),
            method: self.method.filter(|s| !s.is_empty()),
            url: self.url.filter(|s| !s.is_empty()),
        })
    }

    fn from_target(target: &RequestTarget) -> Option<Self> {
        let path = fs_safe::encode_posix_relative(&target.path)?;
        Some(Self {
            path,
            block_index: target.block_index,
            line: target.line,
            name: target.name.clone(),
            request_id: target.request_id.clone(),
            method: target.method.clone(),
            url: target.url.clone(),
        })
    }
}

#[derive(Serialize, Deserialize)]
struct RawPin {
    path: String,
    block_index: usize,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
}

impl RawPin {
    fn into_pin(self) -> Option<PinnedRequest> {
        let path = fs_safe::decode_posix_relative(&self.path)?;
        let name = if self.name.is_empty() {
            UNNAMED_REQUEST.to_owned()
        } else {
            self.name
        };
        let method = self.method.filter(|s| !s.is_empty());
        let url = self.url.filter(|s| !s.is_empty());
        Some(PinnedRequest {
            path,
            block_index: self.block_index,
            name,
            method,
            url,
        })
    }

    fn from_pin(pin: &PinnedRequest) -> Option<Self> {
        let path = fs_safe::encode_posix_relative(&pin.path)?;
        Some(Self {
            path,
            block_index: pin.block_index,
            name: pin.name.clone(),
            method: pin.method.clone(),
            url: pin.url.clone(),
        })
    }
}

pub(super) enum LoadOutcome {
    Missing,
    Loaded(DiskState),
    /// Unparseable JSON or invalid state structure; safe to replace on next save.
    Corrupt(String),
}

pub(super) fn load_disk_state(path: &Path) -> Result<LoadOutcome> {
    let Some(bytes) =
        fs_safe::read_bytes_bounded_optional(path, MAX_STATE_BYTES, "State file", "4 MiB limit")?
    else {
        return Ok(LoadOutcome::Missing);
    };
    let json_bytes = crate::strip_utf8_bom_bytes(&bytes);
    let raw: StateFile = match serde_json::from_slice(json_bytes) {
        Ok(raw) => raw,
        Err(error) => {
            return Ok(LoadOutcome::Corrupt(format!(
                "State file is invalid: {error}"
            )));
        }
    };

    let last_workspace = raw
        .last_workspace
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    let mut workspaces = BTreeMap::new();
    for (ws_key, ws_state) in raw.workspaces {
        let mut seen = BTreeSet::new();
        let mut pins = Vec::new();
        for item in ws_state.pins {
            let Some(pin) = item.into_pin() else {
                continue;
            };
            if seen.insert((pin.path.clone(), pin.block_index)) {
                pins.push(pin);
            }
        }
        let last_env = ws_state.last_env.as_deref().and_then(decode_env_path);
        let last_request = ws_state.last_request.and_then(RawLastRequest::into_target);
        let entry = WorkspaceDiskState {
            pins,
            last_env,
            last_request,
        };
        if !entry.is_empty() {
            workspaces.insert(ws_key, entry);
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
    fs::create_dir_all(parent).context("Could not create ReqDeck state directory")?;

    let mut workspaces = BTreeMap::new();
    for (ws_key, ws_state) in &state.workspaces {
        let encoded_pins: Vec<RawPin> = ws_state.pins.iter().filter_map(RawPin::from_pin).collect();
        let encoded_env = ws_state.last_env.as_deref().and_then(encode_env_path);
        let encoded_request = ws_state
            .last_request
            .as_ref()
            .and_then(RawLastRequest::from_target);
        if !encoded_pins.is_empty() || encoded_env.is_some() || encoded_request.is_some() {
            workspaces.insert(
                ws_key.clone(),
                WorkspaceState {
                    pins: encoded_pins,
                    last_env: encoded_env,
                    last_request: encoded_request,
                },
            );
        }
    }

    let file = StateFile {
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
