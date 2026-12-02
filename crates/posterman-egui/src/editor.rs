use eframe::egui::{self, FontId, text::LayoutJob};
use posterman_core::{
    editor::{EditorBuffer, SyntaxKind},
    highlight::ResponseHighlightContext,
};
use std::{collections::BTreeSet, path::PathBuf};

pub struct HighlightCache {
    job: LayoutJob,
    font: Option<FontId>,
    dark: bool,
    kind: SyntaxKind,
    known: BTreeSet<String>,
    trust_known: bool,
    current_file: Option<PathBuf>,
    cached_responses: BTreeSet<(PathBuf, String)>,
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
            current_file: None,
            cached_responses: BTreeSet::new(),
        }
    }
}

pub struct SliceConfig<'a> {
    pub kind: SyntaxKind,
    pub id: egui::Id,
    pub known: Option<&'a BTreeSet<String>>,
    pub responses: Option<ResponseHighlightContext<'a>>,
    pub first_line_number: usize,
    pub desired_rows: usize,
    pub min_gutter_digits: usize,
}

/// Merge disk/process variable names with file-level `@var` declarations.
/// Returns `None` when `layers` is `None` (snapshot failed to load, so unknown
/// names are not painted red).
pub fn known_variables(
    full_text: &str,
    layers: Option<&BTreeSet<String>>,
) -> Option<BTreeSet<String>> {
    let layers = layers?;
    let mut known = layers.clone();
    if let Ok(file) = posterman_core::env::file_variables(full_text) {
        known.extend(file.into_keys());
    }
    Some(known)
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
    cached_responses: Option<&BTreeSet<(PathBuf, String)>>,
) -> egui::text_edit::TextEditOutput {
    let kind = buffer.syntax_kind();
    let known = known_variables(&buffer.text, layers);
    let responses = cached_responses.map(|cached_responses| ResponseHighlightContext {
        current_file: &buffer.path,
        cached_responses,
    });
    show_slice(
        ui,
        &mut buffer.text,
        cache,
        SliceConfig {
            kind,
            id,
            known: known.as_ref(),
            responses,
            first_line_number: 1,
            desired_rows: 30,
            min_gutter_digits: 1,
        },
    )
}

/// Render a syntax-highlighted, line-numbered `TextEdit` over an arbitrary string slice
/// (used by both full-file Raw view and expanded collapsible request/preamble cards).
pub fn show_slice(
    ui: &mut egui::Ui,
    text: &mut String,
    cache: &mut HighlightCache,
    config: SliceConfig<'_>,
) -> egui::text_edit::TextEditOutput {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let dark = ui.visuals().dark_mode;
    let line_count = text.bytes().filter(|&byte| byte == b'\n').count() + 1;
    let max_line = config.first_line_number + line_count.saturating_sub(1);
    let digits = max_line
        .max(1)
        .to_string()
        .len()
        .max(config.min_gutter_digits);
    let gutter_width = ui.fonts_mut(|fonts| fonts.glyph_width(&font, '0')) * digits as f32 + 16.0;
    let trust_known = config.known.is_some();
    let kind = config.kind;
    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, _width: f32| {
        let content = buf.as_str();
        let known_changed = match config.known {
            Some(known) => !cache.trust_known || &cache.known != known,
            None => cache.trust_known,
        };
        let responses_changed = match config.responses {
            Some(ctx) => {
                cache.current_file.as_deref() != Some(ctx.current_file)
                    || &cache.cached_responses != ctx.cached_responses
            }
            None => cache.current_file.is_some() || !cache.cached_responses.is_empty(),
        };
        if cache.job.text != content
            || cache.font.as_ref() != Some(&font)
            || cache.dark != dark
            || cache.kind != kind
            || known_changed
            || responses_changed
        {
            cache.job = match kind {
                SyntaxKind::Http => crate::highlight::http_layout(
                    content,
                    font.clone(),
                    dark,
                    config.known,
                    config.responses,
                ),
                SyntaxKind::Env => {
                    crate::highlight::env_layout(content, font.clone(), dark, config.known)
                }
                SyntaxKind::Plain => crate::highlight::plain_layout(content, font.clone(), dark),
            };
            cache.font = Some(font.clone());
            cache.dark = dark;
            cache.kind = kind;
            if let Some(known) = config.known {
                cache.known.clone_from(known);
            } else {
                cache.known.clear();
            }
            cache.trust_known = trust_known;
            if let Some(ctx) = config.responses {
                cache.current_file = Some(ctx.current_file.to_path_buf());
                cache.cached_responses.clone_from(ctx.cached_responses);
            } else {
                cache.current_file = None;
                cache.cached_responses.clear();
            }
        }
        ui.fonts_mut(|fonts| fonts.layout_job(cache.job.clone()))
    };
    ui.horizontal_top(|ui| {
        let (_, gutter) = ui.allocate_space(egui::vec2(gutter_width, 0.0));
        let output = egui::TextEdit::multiline(text)
            .id(config.id)
            .font(font.clone())
            .code_editor()
            .desired_width(f32::INFINITY)
            .desired_rows(config.desired_rows)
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
                    (config.first_line_number + index).to_string(),
                    font.clone(),
                    ui.visuals().weak_text_color().gamma_multiply(0.5),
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
                    let output = show(
                        ui,
                        &mut buffer,
                        &mut cache,
                        egui::Id::new("test"),
                        None,
                        None,
                    );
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
