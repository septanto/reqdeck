use eframe::egui::{self, Color32, FontId, Vec2, text::LayoutJob};
use std::path::Path;

/// Primary shortcut modifier label for the current platform (`Cmd` on macOS, `Ctrl` elsewhere).
pub const fn command_key_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    }
}

/// Format a primary shortcut hint such as `Ctrl+P` (or `Cmd+P` on macOS).
pub fn shortcut_label(key: &str) -> String {
    format!("{}+{key}", command_key_name())
}

/// Format a byte count concisely for response size badges (`512 B`, `1.5 KB`, `2.00 MB`).
pub fn format_bytes(bytes: usize) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let kb = bytes as f64 / 1024.0;
    // Switch to MB before one decimal of KB would round up to the next unit, so a body
    // just under 1 MiB shows `1.00 MB` instead of `1024.0 KB`.
    if kb < 1023.95 {
        format!("{kb:.1} KB")
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub(crate) fn galley(
    ui: &egui::Ui,
    text: &str,
    font: &FontId,
    color: Color32,
) -> std::sync::Arc<egui::Galley> {
    ui.ctx()
        .fonts_mut(|fonts| fonts.layout_no_wrap(text.to_owned(), font.clone(), color))
}

pub(crate) fn text_size(ui: &egui::Ui, text: &str, font: &FontId) -> Vec2 {
    galley(ui, text, font, Color32::WHITE).size()
}

/// Lay out single-line `text` truncated with an ellipsis to fit within `max_width`.
pub(crate) fn galley_truncated(
    ui: &egui::Ui,
    text: &str,
    max_width: f32,
    font: &FontId,
    color: Color32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font.clone(), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_width.max(0.0));
    ui.ctx().fonts_mut(|fonts| fonts.layout_job(job))
}

/// Formatted display metadata for an open workspace directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceDisplayPath {
    /// Short basename shown as the primary title (e.g. `posterman-dev-wrkspc`).
    pub folder_name: String,
    /// Human-readable full path with Windows verbatim prefixes (`\\?\`, `\\?\UNC\`) stripped.
    pub display_path: String,
    /// Short uppercase-friendly location badge for the workspace popover (e.g. `WSL · archVCP` or `Workspace`).
    pub location_badge: String,
    /// Subtle one-line location subtitle for the sidebar workspace switcher.
    pub subtitle: Option<String>,
}

/// Strip Windows extended-length verbatim prefixes (`\\?\UNC\...` -> `\\...`, `\\?\C:\...` -> `C:\...`)
/// and extract clean folder name, WSL distro metadata, and parent subtitle for UI display.
pub fn format_workspace_path(root: &Path) -> WorkspaceDisplayPath {
    let raw = root.display().to_string();
    let display_path = strip_windows_verbatim_prefix(&raw);

    let wsl_distro = extract_wsl_distro(&display_path);
    let folder_name = extract_basename(&display_path)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| display_path.clone());

    let (location_badge, subtitle) = if let Some(distro) = wsl_distro {
        let label = format!("WSL · {distro}");
        (label.clone(), Some(label))
    } else {
        let subtitle = extract_parent_hint(&display_path);
        ("Workspace".to_owned(), subtitle)
    };

    WorkspaceDisplayPath {
        folder_name,
        display_path,
        location_badge,
        subtitle,
    }
}

fn strip_windows_verbatim_prefix(raw: &str) -> String {
    if let Some(rest) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix(r"\\?\unc\"))
    {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.to_owned()
    }
}

fn extract_wsl_distro(display_path: &str) -> Option<&str> {
    let lower = display_path.to_ascii_lowercase();
    let prefix_len = if lower.starts_with(r"\\wsl.localhost\") {
        r"\\wsl.localhost\".len()
    } else if lower.starts_with(r"\\wsl$\") {
        r"\\wsl$\".len()
    } else {
        return None;
    };
    let rest = &display_path[prefix_len..];
    let distro = rest.split(['\\', '/']).next()?;
    (!distro.is_empty()).then_some(distro)
}

fn extract_basename(display_path: &str) -> Option<&str> {
    let trimmed = display_path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return None;
    }
    trimmed.rsplit(['/', '\\']).next()
}

fn extract_parent_hint(display_path: &str) -> Option<String> {
    let sep = if display_path.contains('\\') && !display_path.contains('/') {
        '\\'
    } else {
        '/'
    };
    let trimmed = display_path.trim_end_matches(['/', '\\']);
    let idx = trimmed.rfind(['/', '\\'])?;
    let parent = &trimmed[..idx];
    if parent.is_empty() || parent == r"\" {
        return Some(sep.to_string());
    }
    let parts: Vec<&str> = parent
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .collect();
    match parts.as_slice() {
        [] => None,
        [single] => Some(if parent.starts_with('/') {
            format!("/{single}")
        } else {
            (*single).to_owned()
        }),
        [.., prev, last] => {
            if parts.len() == 2 && !parent.starts_with('/') && !parent.starts_with(r"\\") {
                Some(format!("{prev}{sep}{last}"))
            } else {
                Some(format!("…{sep}{prev}{sep}{last}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_byte_sizes_concisely() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.00 MB");
    }

    #[test]
    fn promotes_to_megabytes_before_kilobytes_round_up() {
        // One decimal of KB must never render as the next unit (`1024.0 KB`).
        assert_eq!(format_bytes(1024 * 1024 - 1), "1.00 MB");
        assert_eq!(format_bytes(1024 * 1024), "1.00 MB");
        assert_eq!(format_bytes(1024 * 1023), "1023.0 KB");
        assert_eq!(format_bytes(1024 * 1024 - 512), "1023.5 KB");
    }

    #[test]
    fn formats_workspace_paths_cleanly_across_wsl_windows_and_posix() {
        let wsl = format_workspace_path(Path::new(
            r"\\?\UNC\wsl.localhost\archVCP\home\siprianus\posterman-dev-wrkspc",
        ));
        assert_eq!(wsl.folder_name, "posterman-dev-wrkspc");
        assert_eq!(
            wsl.display_path,
            r"\\wsl.localhost\archVCP\home\siprianus\posterman-dev-wrkspc"
        );
        assert_eq!(wsl.location_badge, "WSL · archVCP");
        assert_eq!(wsl.subtitle.as_deref(), Some("WSL · archVCP"));

        let win = format_workspace_path(Path::new(r"\\?\C:\Users\dev\code\posterman"));
        assert_eq!(win.folder_name, "posterman");
        assert_eq!(win.display_path, r"C:\Users\dev\code\posterman");
        assert_eq!(win.location_badge, "Workspace");
        assert_eq!(win.subtitle.as_deref(), Some(r"…\dev\code"));

        let posix = format_workspace_path(Path::new("/home/siprianus/btc/posterman"));
        assert_eq!(posix.folder_name, "posterman");
        assert_eq!(posix.display_path, "/home/siprianus/btc/posterman");
        assert_eq!(posix.location_badge, "Workspace");
        assert_eq!(posix.subtitle.as_deref(), Some("…/siprianus/btc"));
    }
}
