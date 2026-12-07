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
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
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

/// Elide `path` from the left, keeping the nearest directories.
///
/// `/home/me/src/posterman` becomes e.g. `…/src/posterman` when space is tight.
pub(crate) fn elide_left(ui: &egui::Ui, path: &Path, max_width: f32, font: &FontId) -> String {
    let full = path.display().to_string();
    if text_size(ui, &full, font).x <= max_width {
        return full;
    }
    let parts: Vec<String> = path
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let start_min = usize::from(parts.len() > 1);
    for start in start_min..parts.len() {
        let candidate = format!("…/{}", parts[start..].join("/"));
        if text_size(ui, &candidate, font).x <= max_width {
            return candidate;
        }
    }
    "…".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elide_left_keeps_nearest_rightmost_directories() {
        let ctx = egui::Context::default();
        let path = Path::new("/home/developer/projects/posterman");
        let font = FontId::proportional(13.0);
        let mut elided = String::new();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let full_w = text_size(ui, &path.display().to_string(), &font).x;
            let short_w = text_size(ui, "…/projects/posterman", &font).x + 2.0;
            assert!(short_w < full_w);
            elided = elide_left(ui, path, short_w, &font);
        })
        .textures_delta
        .clear();
        assert_eq!(elided, "…/projects/posterman");
    }

    #[test]
    fn formats_byte_sizes_concisely() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.00 MB");
    }
}
