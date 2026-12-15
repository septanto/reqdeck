use eframe::egui::{self, Color32, FontId, Vec2, text::LayoutJob};

pub use posterman_core::fs_safe::format_workspace_path;
pub use posterman_core::response::format_bytes;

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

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
