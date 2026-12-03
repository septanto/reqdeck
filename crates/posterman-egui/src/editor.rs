use eframe::egui::{self, FontId, text::LayoutJob};
use posterman_core::{
    editor::{EditorBuffer, SyntaxKind},
    highlight::{ResponseHighlightContext, TokenKind},
};
use std::{collections::BTreeSet, path::PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SliceSyntax {
    File(SyntaxKind),
    Body { json_content_type: Option<bool> },
}

impl Default for SliceSyntax {
    fn default() -> Self {
        Self::File(SyntaxKind::Plain)
    }
}

#[derive(Default)]
pub struct HighlightCache {
    job: LayoutJob,
    font: Option<FontId>,
    dark: bool,
    syntax: SliceSyntax,
    known: BTreeSet<String>,
    trust_known: bool,
    current_file: Option<PathBuf>,
    cached_responses: BTreeSet<(PathBuf, String)>,
}

pub struct SliceConfig<'a> {
    pub syntax: SliceSyntax,
    pub id: egui::Id,
    pub known: Option<&'a BTreeSet<String>>,
    pub responses: Option<ResponseHighlightContext<'a>>,
    pub first_line_number: usize,
    pub desired_rows: usize,
    pub min_gutter_digits: usize,
    pub show_line_numbers: bool,
    pub hint_text: Option<&'a str>,
    pub frame: bool,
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
            syntax: SliceSyntax::File(kind),
            id,
            known: known.as_ref(),
            responses,
            first_line_number: 1,
            desired_rows: 30,
            min_gutter_digits: 1,
            show_line_numbers: true,
            hint_text: None,
            frame: true,
        },
    )
}

/// Render a syntax-highlighted `TextEdit` over an arbitrary string slice, optionally with
/// line numbers (used by full-file Raw view and expanded collapsible request/preamble cards).
pub fn show_slice(
    ui: &mut egui::Ui,
    text: &mut String,
    cache: &mut HighlightCache,
    config: SliceConfig<'_>,
) -> egui::text_edit::TextEditOutput {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let dark = ui.visuals().dark_mode;
    let trust_known = config.known.is_some();
    let syntax = config.syntax;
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
            || cache.syntax != syntax
            || known_changed
            || responses_changed
        {
            cache.job = match syntax {
                SliceSyntax::File(SyntaxKind::Http) => crate::highlight::http_layout(
                    content,
                    font.clone(),
                    dark,
                    config.known,
                    config.responses,
                ),
                SliceSyntax::File(SyntaxKind::Env) => {
                    crate::highlight::env_layout(content, font.clone(), dark, config.known)
                }
                SliceSyntax::File(SyntaxKind::Plain) => {
                    crate::highlight::plain_layout(content, font.clone(), dark)
                }
                SliceSyntax::Body { json_content_type } => crate::highlight::body_layout(
                    content,
                    font.clone(),
                    dark,
                    json_content_type,
                    config.known,
                    config.responses,
                ),
            };
            cache.font = Some(font.clone());
            cache.dark = dark;
            cache.syntax = syntax;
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

    let line_count = text.bytes().filter(|&byte| byte == b'\n').count() + 1;

    let mut edit = egui::TextEdit::multiline(text)
        .id(config.id)
        .font(font.clone())
        .code_editor()
        .desired_width(f32::INFINITY)
        .desired_rows(config.desired_rows)
        .cursor_at_end(false)
        .lock_focus(true)
        .layouter(&mut layouter);
    if !config.frame {
        edit = edit.frame(egui::Frame::NONE);
    }
    if let Some(hint) = config.hint_text {
        edit = edit.hint_text(hint);
    }

    if !config.show_line_numbers {
        return edit.show(ui);
    }

    let max_line = config.first_line_number + line_count.saturating_sub(1);
    let digits = max_line
        .max(1)
        .to_string()
        .len()
        .max(config.min_gutter_digits);
    let gutter_width = ui.fonts_mut(|fonts| fonts.glyph_width(&font, '0')) * digits as f32 + 16.0;

    ui.horizontal_top(|ui| {
        let (_, gutter) = ui.allocate_space(egui::vec2(gutter_width, 0.0));
        let output = edit.show(ui);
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

pub struct VariableFieldConfig<'a> {
    pub id: egui::Id,
    pub base_kind: TokenKind,
    pub known: Option<&'a BTreeSet<String>>,
    pub responses: Option<ResponseHighlightContext<'a>>,
    pub hint_text: &'a str,
    pub desired_width: f32,
    pub frame: bool,
}

/// Render a single-line monospace `TextEdit` with live `{{variable}}` and response-reference
/// syntax highlighting (used for URL and HTTP header value fields in Cards view).
pub fn show_variable_singleline(
    ui: &mut egui::Ui,
    text: &mut String,
    config: VariableFieldConfig<'_>,
) -> egui::text_edit::TextEditOutput {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let dark = ui.visuals().dark_mode;
    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, _width: f32| {
        let job = crate::highlight::variable_layout(
            buf.as_str(),
            font.clone(),
            dark,
            config.base_kind,
            config.known,
            config.responses,
        );
        ui.fonts_mut(|fonts| fonts.layout_job(job))
    };
    let mut edit = egui::TextEdit::singleline(text)
        .id(config.id)
        .font(font.clone())
        .hint_text(config.hint_text)
        .desired_width(config.desired_width)
        .layouter(&mut layouter);
    if !config.frame {
        edit = edit
            .frame(egui::Frame::NONE)
            .margin(egui::Margin::symmetric(0, 2));
    }
    edit.show(ui)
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

    #[test]
    fn show_slice_without_line_numbers_omits_gutter_space() {
        let ctx = egui::Context::default();
        let mut with_gutter_x = 0.0;
        let mut without_gutter_x = 0.0;
        let mut text_a = "{\n  \"a\": 1\n}".to_owned();
        let mut text_b = text_a.clone();
        let mut cache_a = HighlightCache::default();
        let mut cache_b = HighlightCache::default();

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
                    let out_a = show_slice(
                        ui,
                        &mut text_a,
                        &mut cache_a,
                        SliceConfig {
                            syntax: SliceSyntax::Body {
                                json_content_type: Some(true),
                            },
                            id: egui::Id::new("with_gutter"),
                            known: None,
                            responses: None,
                            first_line_number: 1,
                            desired_rows: 3,
                            min_gutter_digits: 2,
                            show_line_numbers: true,
                            hint_text: None,
                            frame: false,
                        },
                    );
                    with_gutter_x = out_a.galley_pos.x;

                    let out_b = show_slice(
                        ui,
                        &mut text_b,
                        &mut cache_b,
                        SliceConfig {
                            syntax: SliceSyntax::Body {
                                json_content_type: Some(true),
                            },
                            id: egui::Id::new("without_gutter"),
                            known: None,
                            responses: None,
                            first_line_number: 1,
                            desired_rows: 3,
                            min_gutter_digits: 2,
                            show_line_numbers: false,
                            hint_text: Some("Request body…"),
                            frame: false,
                        },
                    );
                    without_gutter_x = out_b.galley_pos.x;
                });
            },
        )
        .textures_delta
        .clear();

        assert!(
            with_gutter_x > without_gutter_x + 20.0,
            "gutter should offset galley horizontally when line numbers are enabled: with={with_gutter_x}, without={without_gutter_x}"
        );
    }
}
