use eframe::egui::{self, Color32, FontId, Vec2, text::LayoutJob};

pub use reqdeck_core::fs_safe::format_workspace_path;
pub use reqdeck_core::response::format_bytes;

/// Primary shortcut modifier label for the current platform (`Cmd` on macOS, `Ctrl` elsewhere).
const fn command_key_name() -> &'static str {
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

/// Format an Alt/Option shortcut hint such as `Alt+↓` (or `Option+↓` on macOS).
pub fn alt_shortcut_label(key: &str) -> String {
    let modifier = if cfg!(target_os = "macos") {
        "Option"
    } else {
        "Alt"
    };
    format!("{modifier}+{key}")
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

/// Row height for code: 20 px at the default 13 px editor size, scaling with the font.
pub fn code_line_height(font: &FontId) -> f32 {
    (font.size * 20.0 / 13.0).round()
}

/// URL without a leading `{{baseUrl}}`-style placeholder, which is the same on every request.
pub fn display_path(url: &str) -> &str {
    url.strip_prefix("{{")
        .and_then(|rest| rest.split_once("}}"))
        .map(|(_, path)| path)
        .filter(|path| path.starts_with('/'))
        .unwrap_or(url)
}

/// Build a single-line truncated [`LayoutJob`] where characters at sorted 0-based char indices
/// in `matched_indices` are highlighted with `highlight_color`.
pub fn highlighted_layout_job(
    text: &str,
    matched_indices: &[usize],
    font: FontId,
    base_color: Color32,
    highlight_color: Color32,
    max_width: f32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = max_width.max(1.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');

    let base_fmt = egui::TextFormat {
        font_id: font.clone(),
        color: base_color,
        ..Default::default()
    };
    if matched_indices.is_empty() {
        job.append(text, 0.0, base_fmt);
        return job;
    }

    let hi_fmt = egui::TextFormat {
        font_id: font,
        color: highlight_color,
        ..Default::default()
    };

    let mut match_pos = 0usize;
    let mut run_start = 0usize;
    let mut run_highlighted = false;

    for (char_idx, (byte_idx, _)) in text.char_indices().enumerate() {
        while match_pos < matched_indices.len() && matched_indices[match_pos] < char_idx {
            match_pos += 1;
        }
        let is_hit = match_pos < matched_indices.len() && matched_indices[match_pos] == char_idx;
        if byte_idx == 0 {
            run_highlighted = is_hit;
        } else if is_hit != run_highlighted {
            job.append(
                &text[run_start..byte_idx],
                0.0,
                if run_highlighted {
                    hi_fmt.clone()
                } else {
                    base_fmt.clone()
                },
            );
            run_start = byte_idx;
            run_highlighted = is_hit;
        }
    }
    if run_start < text.len() {
        job.append(
            &text[run_start..],
            0.0,
            if run_highlighted { hi_fmt } else { base_fmt },
        );
    }
    job
}

#[cfg(test)]
mod tests {
    use super::display_path;

    #[test]
    fn display_path_drops_only_a_leading_placeholder_followed_by_a_path() {
        assert_eq!(display_path("{{baseUrl}}/groups/{{id}}"), "/groups/{{id}}");
        assert_eq!(display_path("https://{{host}}/a"), "https://{{host}}/a");
        assert_eq!(display_path("{{url}}"), "{{url}}");
        assert_eq!(display_path("{{host}}:80/a"), "{{host}}:80/a");
    }
}
