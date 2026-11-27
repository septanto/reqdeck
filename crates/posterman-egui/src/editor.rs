use eframe::egui::{self, FontId, text::LayoutJob};
use posterman_core::editor::{EditorBuffer, SyntaxKind};
use std::collections::BTreeSet;

pub struct HighlightCache {
    job: LayoutJob,
    font: Option<FontId>,
    dark: bool,
    kind: SyntaxKind,
    known: BTreeSet<String>,
    trust_known: bool,
}

impl Default for HighlightCache {
    fn default() -> Self {
        Self {
            job: LayoutJob::default(),
            font: None,
            dark: false,
            kind: SyntaxKind::Plain,
            known: BTreeSet::new(),
            trust_known: false,
        }
    }
}

/// One unwrapped row per logical line. The gutter uses the TextEdit's actual
/// galley positions, so edits, empty lines, and scrolling cannot desynchronise it.
///
/// `layers` is the disk and process name snapshot. `None` means that snapshot
/// failed to load, so unknown names are not painted red. File-level names are
/// merged from the buffer either way, but only trusted when `layers` is `Some`.
pub fn show(
    ui: &mut egui::Ui,
    buffer: &mut EditorBuffer,
    cache: &mut HighlightCache,
    id: egui::Id,
    layers: Option<&BTreeSet<String>>,
) -> egui::text_edit::TextEditOutput {
    let kind = buffer.syntax_kind();
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let dark = ui.visuals().dark_mode;
    let digits = (buffer.text.bytes().filter(|&byte| byte == b'\n').count() + 1)
        .to_string()
        .len();
    let gutter_width = ui.fonts_mut(|fonts| fonts.glyph_width(&font, '0')) * digits as f32 + 16.0;
    let mut known = layers.cloned().unwrap_or_default();
    if let Ok(file) = posterman_core::env::file_variables(&buffer.text) {
        known.extend(file.into_keys());
    }
    let trust_known = layers.is_some();
    let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _width: f32| {
        let text = text.as_str();
        if cache.job.text != text
            || cache.font.as_ref() != Some(&font)
            || cache.dark != dark
            || cache.kind != kind
            || cache.known != known
            || cache.trust_known != trust_known
        {
            let names = trust_known.then_some(&known);
            cache.job = match kind {
                SyntaxKind::Http => crate::highlight::http_layout(text, font.clone(), dark, names),
                SyntaxKind::Env => crate::highlight::env_layout(text, font.clone(), dark, names),
                SyntaxKind::Plain => crate::highlight::plain_layout(text, font.clone(), dark),
            };
            cache.font = Some(font.clone());
            cache.dark = dark;
            cache.kind = kind;
            cache.known.clone_from(&known);
            cache.trust_known = trust_known;
        }
        ui.fonts_mut(|fonts| fonts.layout_job(cache.job.clone()))
    };
    ui.horizontal_top(|ui| {
        let (_, gutter) = ui.allocate_space(egui::vec2(gutter_width, 0.0));
        let output = egui::TextEdit::multiline(&mut buffer.text)
            .id(id)
            .font(font.clone())
            .code_editor()
            .desired_width(f32::INFINITY)
            .desired_rows(30)
            .cursor_at_end(false)
            .lock_focus(true)
            .layouter(&mut layouter)
            .show(ui);
        for (index, row) in output.galley.rows.iter().enumerate() {
            let y = output.galley_pos.y + row.rect().center().y;
            if ui.clip_rect().y_range().contains(y) {
                ui.painter().text(
                    egui::pos2(gutter.right() - 6.0, y),
                    egui::Align2::RIGHT_CENTER,
                    (index + 1).to_string(),
                    font.clone(),
                    ui.visuals().weak_text_color(),
                );
            }
        }
        output
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    #[test]
    fn editor_has_one_galley_row_per_logical_line_even_for_long_lines() {
        let dir = tempfile::tempdir().unwrap();
        let text = format!("### Test\nGET http://localhost/{}\n\n", "x".repeat(2000));
        fs::write(dir.path().join("test.http"), &text).unwrap();
        let mut buffer = EditorBuffer::load(dir.path(), Path::new("test.http")).unwrap();
        let mut cache = HighlightCache::default();
        let ctx = egui::Context::default();
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 300.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let output = show(ui, &mut buffer, &mut cache, egui::Id::new("test"), None);
                    assert_eq!(output.galley.rows.len(), 4);
                });
            },
        )
        .textures_delta
        .clear();
        assert_eq!(buffer.text, text);
        assert!(!buffer.is_dirty());
    }
}
