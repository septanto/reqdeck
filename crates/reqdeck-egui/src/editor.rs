use eframe::egui::{self, FontId};
use reqdeck_core::highlight::{ResponseHighlightContext, Span, TokenKind};
use std::{collections::BTreeSet, ops::Range, path::PathBuf, sync::Arc};

/// Copy-on-write `egui::TextBuffer` backed by an immutable `&str` slice so unmodified
/// card/header/body fields avoid cloning their text on every frame.
pub struct EditBuffer<'a> {
    original: &'a str,
    edited: Option<String>,
}

impl<'a> EditBuffer<'a> {
    pub fn new(original: &'a str) -> Self {
        Self {
            original,
            edited: None,
        }
    }

    pub fn as_str(&self) -> &str {
        self.edited.as_deref().unwrap_or(self.original)
    }

    /// Returns `Some(new_text)` if the buffer was modified to differ from `original`.
    pub fn into_changed(self) -> Option<String> {
        self.edited.filter(|s| s != self.original)
    }
}

impl egui::TextBuffer for EditBuffer<'_> {
    fn is_mutable(&self) -> bool {
        true
    }

    fn as_str(&self) -> &str {
        self.edited.as_deref().unwrap_or(self.original)
    }

    fn insert_text(&mut self, text: &str, char_index: egui::text::CharIndex) -> usize {
        self.edited
            .get_or_insert_with(|| self.original.to_owned())
            .insert_text(text, char_index)
    }

    fn delete_char_range(&mut self, char_range: Range<egui::text::CharIndex>) {
        self.edited
            .get_or_insert_with(|| self.original.to_owned())
            .delete_char_range(char_range);
    }

    fn clear(&mut self) {
        self.edited = Some(String::new());
    }

    fn replace_with(&mut self, text: &str) {
        self.edited = Some(text.to_owned());
    }

    fn take(&mut self) -> String {
        self.edited
            .take()
            .unwrap_or_else(|| self.original.to_owned())
    }

    fn type_id(&self) -> std::any::TypeId {
        std::any::TypeId::of::<String>()
    }
}

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub enum SliceSyntax {
    #[default]
    Http,
    Body {
        json_content_type: Option<bool>,
        multipart_boundary: Option<String>,
    },
    Variable(TokenKind),
}

#[derive(Default)]
pub struct HighlightCache {
    galley: Option<Arc<egui::Galley>>,
    /// Retained token spans matching the cached galley, enabling hover hit-testing
    /// (e.g. variable provenance tooltips) without re-lexing the buffer.
    spans: Vec<Span>,
    /// Starting byte offset in `galley.job.text` for each visual row in `galley.rows`.
    /// Enables O(log rows + line_len) hover hit-testing in [`crate::variable_tooltip`].
    row_byte_starts: Vec<usize>,
    font: Option<FontId>,
    font_revision: u64,
    pixels_per_point_bits: u32,
    dark: bool,
    syntax: SliceSyntax,
    known_rev: Option<u64>,
    known: BTreeSet<String>,
    trust_known: bool,
    responses_rev: Option<u64>,
    current_file: Option<PathBuf>,
    cached_responses: BTreeSet<(PathBuf, String)>,
    #[cfg(test)]
    highlight_count: usize,
}

fn compute_row_byte_starts(galley: &egui::Galley) -> Vec<usize> {
    let mut starts = Vec::with_capacity(galley.rows.len());
    let mut chars = galley.job.text.char_indices();
    let mut byte_pos = 0;
    for row in &galley.rows {
        starts.push(byte_pos);
        let count = row.char_count_including_newline().0;
        for _ in 0..count {
            if let Some((idx, ch)) = chars.next() {
                byte_pos = idx + ch.len_utf8();
            } else {
                byte_pos = galley.job.text.len();
                break;
            }
        }
    }
    starts
}

impl HighlightCache {
    /// Whether `galley` is the exact cached [`egui::Galley`] instance (`O(1)` pointer check).
    pub fn matches_galley(&self, galley: &Arc<egui::Galley>) -> bool {
        self.galley
            .as_ref()
            .is_some_and(|cached| Arc::ptr_eq(cached, galley))
    }

    /// Starting byte offset in the cached galley's text for visual row `row_index`.
    pub fn row_byte_start(&self, row_index: usize) -> Option<usize> {
        self.row_byte_starts.get(row_index).copied()
    }

    /// Binary-search the retained highlight span covering `byte_offset`, if any.
    pub fn span_at_byte(&self, byte_offset: usize) -> Option<&Span> {
        let idx = self
            .spans
            .binary_search_by(|span| {
                if byte_offset < span.range.start {
                    std::cmp::Ordering::Greater
                } else if byte_offset >= span.range.end {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .ok()?;
        self.spans.get(idx)
    }

    fn layout_cached(&mut self, ui: &egui::Ui, req: LayoutRequest<'_>) -> Arc<egui::Galley> {
        let LayoutRequest {
            content,
            font,
            dark,
            syntax,
            known,
            known_rev,
            responses,
            responses_rev,
        } = req;
        let ppp_bits = ui.ctx().pixels_per_point().to_bits();
        let font_revision = crate::fonts::revision(ui.ctx());
        let trust_known = known.is_some();
        let known_changed = match (known_rev, self.known_rev) {
            (Some(rev), Some(cached_rev)) => rev != cached_rev || self.trust_known != trust_known,
            (None, None) => match known {
                Some(k) => !self.trust_known || &self.known != k,
                None => self.trust_known,
            },
            _ => true,
        };
        let responses_changed = match (responses_rev, self.responses_rev) {
            (Some(rev), Some(cached_rev)) => {
                rev != cached_rev
                    || self.current_file.as_deref() != responses.map(|ctx| ctx.current_file)
            }
            (None, None) => match responses {
                Some(ctx) => {
                    self.current_file.as_deref() != Some(ctx.current_file)
                        || &self.cached_responses != ctx.cached_responses
                }
                None => self.current_file.is_some() || !self.cached_responses.is_empty(),
            },
            _ => true,
        };

        let highlight_valid = self.galley.as_ref().is_some_and(|galley| {
            galley.job.text == content
                && self.font.as_ref() == Some(font)
                && self.dark == dark
                && &self.syntax == syntax
                && !known_changed
                && !responses_changed
        });

        if highlight_valid
            && self.font_revision == font_revision
            && self.pixels_per_point_bits == ppp_bits
            && let Some(galley) = &self.galley
        {
            return Arc::clone(galley);
        }

        let mut job = if highlight_valid && let Some(galley) = &self.galley {
            // Highlighting inputs are unchanged; reuse the highlighted LayoutJob and only
            // re-run text layout (e.g. when changing zoom or fonts).
            (*galley.job).clone()
        } else {
            let (job, spans) = match syntax {
                SliceSyntax::Http => crate::highlight::http_layout_with_spans(
                    content,
                    font.clone(),
                    dark,
                    known,
                    responses,
                ),
                SliceSyntax::Body {
                    json_content_type,
                    multipart_boundary,
                } => crate::highlight::body_layout_with_spans(
                    content,
                    font.clone(),
                    dark,
                    *json_content_type,
                    multipart_boundary.as_deref(),
                    known,
                    responses,
                ),
                SliceSyntax::Variable(base_kind) => crate::highlight::variable_layout_with_spans(
                    content,
                    font.clone(),
                    dark,
                    *base_kind,
                    known,
                    responses,
                ),
            };
            self.spans = spans;
            #[cfg(test)]
            {
                self.highlight_count += 1;
            }
            job
        };
        job.wrap.max_width = f32::INFINITY;
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        self.row_byte_starts = compute_row_byte_starts(&galley);
        self.galley = Some(Arc::clone(&galley));
        self.font_revision = font_revision;
        self.pixels_per_point_bits = ppp_bits;
        if !highlight_valid {
            self.font = Some(font.clone());
            self.dark = dark;
            self.syntax = syntax.clone();
            self.trust_known = trust_known;
            self.known_rev = known_rev;
            if known_rev.is_some() {
                self.known.clear();
            } else if let Some(known) = known {
                self.known.clone_from(known);
            } else {
                self.known.clear();
            }
            self.responses_rev = responses_rev;
            if let Some(ctx) = responses {
                self.current_file = Some(ctx.current_file.to_path_buf());
                if responses_rev.is_some() {
                    self.cached_responses.clear();
                } else {
                    self.cached_responses.clone_from(ctx.cached_responses);
                }
            } else {
                self.current_file = None;
                self.cached_responses.clear();
            }
        }
        galley
    }
}

pub struct SliceConfig<'a> {
    pub syntax: SliceSyntax,
    pub id: egui::Id,
    pub known: Option<&'a BTreeSet<String>>,
    pub known_rev: Option<u64>,
    pub responses: Option<ResponseHighlightContext<'a>>,
    pub responses_rev: Option<u64>,
    pub desired_rows: usize,
    pub hint_text: Option<&'a str>,
}

/// Merge environment/session variable names with file-level `@var` declarations.
/// Returns `None` when `layers` is `None` (snapshot failed to load, so unknown
/// names are not painted red).
pub fn known_variables(
    full_text: &str,
    layers: Option<&BTreeSet<String>>,
) -> Option<BTreeSet<String>> {
    let layers = layers?;
    let mut known = layers.clone();
    known.extend(reqdeck_core::env::file_variable_names_lossy(full_text));
    Some(known)
}

struct LayoutRequest<'a> {
    content: &'a str,
    font: &'a FontId,
    dark: bool,
    syntax: &'a SliceSyntax,
    known: Option<&'a BTreeSet<String>>,
    known_rev: Option<u64>,
    responses: Option<ResponseHighlightContext<'a>>,
    responses_rev: Option<u64>,
}

/// Variable and cached-response snapshots used for syntax highlighting in [`crate::code_editor`].
#[derive(Default)]
pub struct EditorHighlightContext<'a> {
    pub known: Option<&'a BTreeSet<String>>,
    pub known_rev: Option<u64>,
    pub cached_responses: Option<&'a BTreeSet<(PathBuf, String)>>,
    pub responses_rev: Option<u64>,
    pub word_wrap: bool,
}

/// Render a frameless, unwrapped, syntax-highlighted `TextEdit` over a card slice
/// (used by expanded collapsible request bodies, malformed cards, and preamble cards).
pub fn show_slice<T: egui::TextBuffer>(
    ui: &mut egui::Ui,
    text: &mut T,
    cache: &mut HighlightCache,
    config: SliceConfig<'_>,
) -> egui::text_edit::TextEditOutput {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let dark = ui.visuals().dark_mode;
    let syntax = config.syntax;
    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, _width: f32| {
        cache.layout_cached(
            ui,
            LayoutRequest {
                content: buf.as_str(),
                font: &font,
                dark,
                syntax: &syntax,
                known: config.known,
                known_rev: config.known_rev,
                responses: config.responses,
                responses_rev: config.responses_rev,
            },
        )
    };
    let mut edit = egui::TextEdit::multiline(text)
        .id(config.id)
        .font(font.clone())
        .code_editor()
        .desired_width(f32::INFINITY)
        .desired_rows(config.desired_rows)
        .cursor_at_end(false)
        .lock_focus(true)
        .frame(egui::Frame::NONE)
        .layouter(&mut layouter);
    if let Some(hint) = config.hint_text {
        edit = edit.hint_text(hint);
    }
    edit.show(ui)
}

pub struct VariableFieldConfig<'a> {
    pub id: egui::Id,
    pub base_kind: TokenKind,
    pub known: Option<&'a BTreeSet<String>>,
    pub known_rev: Option<u64>,
    pub responses: Option<ResponseHighlightContext<'a>>,
    pub responses_rev: Option<u64>,
    pub hint_text: &'a str,
    pub desired_width: f32,
    pub frame: bool,
}

/// Render a single-line monospace `TextEdit` with cached live `{{variable}}` and response-reference
/// syntax highlighting (used for URL and HTTP header value fields in Cards view).
pub fn show_variable_singleline<T: egui::TextBuffer>(
    ui: &mut egui::Ui,
    text: &mut T,
    cache: &mut HighlightCache,
    config: VariableFieldConfig<'_>,
) -> egui::text_edit::TextEditOutput {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let dark = ui.visuals().dark_mode;
    let syntax = SliceSyntax::Variable(config.base_kind);
    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, _width: f32| {
        cache.layout_cached(
            ui,
            LayoutRequest {
                content: buf.as_str(),
                font: &font,
                dark,
                syntax: &syntax,
                known: config.known,
                known_rev: config.known_rev,
                responses: config.responses,
                responses_rev: config.responses_rev,
            },
        )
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

    #[test]
    fn highlight_cache_reuses_arc_galley_on_hit_and_invalidates_on_rev_change() {
        let ctx = egui::Context::default();
        let mut slice_text = "GET {{base}}/users\n".to_owned();
        let mut slice_cache = HighlightCache::default();
        let mut single_text = "{{base}}/users".to_owned();
        let mut single_cache = HighlightCache::default();
        let known = BTreeSet::from(["base".to_owned()]);

        let mut slice_galleys = Vec::new();
        let mut single_galleys = Vec::new();

        for (known_rev, expected_same_as_prev) in [(1_u64, false), (1_u64, true), (2_u64, false)] {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let out_slice = show_slice(
                        ui,
                        &mut slice_text,
                        &mut slice_cache,
                        SliceConfig {
                            syntax: SliceSyntax::Http,
                            id: egui::Id::unique("cached_slice"),
                            known: Some(&known),
                            known_rev: Some(known_rev),
                            responses: None,
                            responses_rev: Some(0),
                            desired_rows: 2,
                            hint_text: None,
                        },
                    );
                    let out_single = show_variable_singleline(
                        ui,
                        &mut single_text,
                        &mut single_cache,
                        VariableFieldConfig {
                            id: egui::Id::unique("cached_single"),
                            base_kind: TokenKind::Url,
                            known: Some(&known),
                            known_rev: Some(known_rev),
                            responses: None,
                            responses_rev: Some(0),
                            hint_text: "",
                            desired_width: 200.0,
                            frame: false,
                        },
                    );
                    if let Some(prev) = slice_galleys.last() {
                        assert_eq!(
                            Arc::ptr_eq(prev, &out_slice.galley),
                            expected_same_as_prev,
                            "slice galley reuse mismatch at rev={known_rev}"
                        );
                    }
                    if let Some(prev) = single_galleys.last() {
                        assert_eq!(
                            Arc::ptr_eq(prev, &out_single.galley),
                            expected_same_as_prev,
                            "singleline galley reuse mismatch at rev={known_rev}"
                        );
                    }
                    slice_galleys.push(out_slice.galley);
                    single_galleys.push(out_single.galley);
                });
            })
            .textures_delta
            .clear();
        }
    }

    #[test]
    fn highlight_cache_tracks_utf8_row_byte_starts_and_invalidates_on_edit() {
        let mut text = "### Café\nGET https://{{host}}/🚀\nX-Test: 1\n".to_owned();
        let mut cache = HighlightCache::default();
        let ctx = egui::Context::default();
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 300.0),
            )),
            ..Default::default()
        };

        let mut first_galley = None;
        ctx.run_ui(input(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let out = show_slice(
                    ui,
                    &mut text,
                    &mut cache,
                    SliceConfig {
                        syntax: SliceSyntax::Http,
                        id: egui::Id::unique("utf8_slice"),
                        known: None,
                        known_rev: None,
                        responses: None,
                        responses_rev: None,
                        desired_rows: 4,
                        hint_text: None,
                    },
                );
                first_galley = Some(Arc::clone(&out.galley));
            });
        })
        .textures_delta
        .clear();

        assert_eq!(cache.highlight_count, 1);
        assert!(cache.matches_galley(first_galley.as_ref().unwrap()));
        assert_eq!(cache.row_byte_start(0), Some(0));
        assert_eq!(cache.row_byte_start(1), Some("### Café\n".len()));
        assert_eq!(
            cache.row_byte_start(2),
            Some("### Café\nGET https://{{host}}/🚀\n".len())
        );
        assert_eq!(cache.row_byte_start(3), Some(text.len()));

        // Second frame with same text reuses the exact galley Arc without re-highlighting.
        let mut second_galley = None;
        ctx.run_ui(input(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let out = show_slice(
                    ui,
                    &mut text,
                    &mut cache,
                    SliceConfig {
                        syntax: SliceSyntax::Http,
                        id: egui::Id::unique("utf8_slice"),
                        known: None,
                        known_rev: None,
                        responses: None,
                        responses_rev: None,
                        desired_rows: 4,
                        hint_text: None,
                    },
                );
                second_galley = Some(Arc::clone(&out.galley));
            });
        })
        .textures_delta
        .clear();
        assert_eq!(cache.highlight_count, 1);
        assert!(Arc::ptr_eq(
            first_galley.as_ref().unwrap(),
            second_galley.as_ref().unwrap()
        ));

        // Mutating the text re-highlights and updates the cached galley.
        text = "GET https://{{host}}\n".to_owned();
        let mut third_galley = None;
        ctx.run_ui(input(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let out = show_slice(
                    ui,
                    &mut text,
                    &mut cache,
                    SliceConfig {
                        syntax: SliceSyntax::Http,
                        id: egui::Id::unique("utf8_slice"),
                        known: None,
                        known_rev: None,
                        responses: None,
                        responses_rev: None,
                        desired_rows: 4,
                        hint_text: None,
                    },
                );
                third_galley = Some(Arc::clone(&out.galley));
            });
        })
        .textures_delta
        .clear();
        assert_eq!(cache.highlight_count, 2);
        assert!(!Arc::ptr_eq(
            first_galley.as_ref().unwrap(),
            third_galley.as_ref().unwrap()
        ));
    }
}
