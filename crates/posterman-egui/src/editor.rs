use eframe::egui::{self, FontId};
use posterman_core::{
    editor::{EditorBuffer, SyntaxKind},
    highlight::{ResponseHighlightContext, Span, TokenKind},
};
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

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SliceSyntax {
    File(SyntaxKind),
    Body {
        json_content_type: Option<bool>,
        multipart_boundary: Option<String>,
    },
    Variable(TokenKind),
}

impl Default for SliceSyntax {
    fn default() -> Self {
        Self::File(SyntaxKind::Plain)
    }
}

#[derive(Default)]
pub struct HighlightCache {
    galley: Option<Arc<egui::Galley>>,
    /// Retained token spans matching the cached galley, enabling hover hit-testing
    /// (e.g. variable provenance tooltips) without re-lexing the buffer.
    spans: Vec<Span>,
    /// For wrapped galleys, maps each visual row index to `Some(logical_line)` (0-based)
    /// when that row starts a logical line, or `None` for wrapped continuation rows.
    /// Empty when unwrapped (where row `i` always begins logical line `i`).
    row_logical_lines: Vec<Option<usize>>,
    /// Starting byte offset in `galley.job.text` for each visual row in `galley.rows`.
    /// Enables O(log rows + line_len) hover hit-testing in [`crate::variable_tooltip`].
    row_byte_starts: Vec<usize>,
    /// Cached logical line count (`\n` count + 1) for the current highlighted text.
    logical_line_count: usize,
    /// Monotonic buffer revision when the cached galley matches an [`EditorBuffer`] directly.
    content_rev: Option<u64>,
    font: Option<FontId>,
    font_revision: u64,
    pixels_per_point_bits: u32,
    wrap_width_bits: Option<u32>,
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

fn quantize_wrap_width(width: f32) -> f32 {
    if width.is_finite() {
        width.max(40.0).floor()
    } else {
        f32::INFINITY
    }
}

fn compute_row_logical_lines(galley: &egui::Galley) -> Vec<Option<usize>> {
    let mut rows = Vec::with_capacity(galley.rows.len());
    let mut logical_line = 0;
    let mut starts_line = true;
    for row in &galley.rows {
        rows.push(starts_line.then_some(logical_line));
        if row.ends_with_newline {
            logical_line += 1;
            starts_line = true;
        } else {
            starts_line = false;
        }
    }
    rows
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
    /// Drop cached galley, token spans, and variable snapshots (e.g. on workspace switch).
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The exact text string that the cached galley and token spans were computed from.
    #[cfg(test)]
    pub fn cached_text(&self) -> Option<&str> {
        self.galley.as_deref().map(|g| g.job.text.as_str())
    }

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

    /// Cached logical line count when `content_rev` and `byte_len` match the cached galley.
    fn logical_line_count_for(&self, content_rev: Option<u64>, byte_len: usize) -> Option<usize> {
        let rev = content_rev?;
        if self.content_rev == Some(rev)
            && self
                .galley
                .as_deref()
                .is_some_and(|g| g.job.text.len() == byte_len)
        {
            Some(self.logical_line_count)
        } else {
            None
        }
    }

    /// Record the post-edit buffer revision when `galley` is the cached galley.
    fn sync_content_rev(&mut self, galley: &Arc<egui::Galley>, rev: u64) {
        if self.matches_galley(galley) {
            self.content_rev = Some(rev);
        }
    }

    /// Retained token spans matching the cached galley.
    pub fn spans(&self) -> &[Span] {
        &self.spans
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
            content_rev,
            font,
            dark,
            syntax,
            wrap_width,
            known,
            known_rev,
            responses,
            responses_rev,
        } = req;
        let ppp_bits = ui.ctx().pixels_per_point().to_bits();
        let wrap_width = wrap_width.map(quantize_wrap_width);
        let wrap_width_bits = wrap_width.map(f32::to_bits);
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
            let content_matches = match (content_rev, self.content_rev) {
                (Some(rev), Some(cached_rev)) if rev == cached_rev => {
                    galley.job.text.len() == content.len()
                }
                _ => galley.job.text == content,
            };
            content_matches
                && self.font.as_ref() == Some(font)
                && self.dark == dark
                && &self.syntax == syntax
                && !known_changed
                && !responses_changed
        });

        if highlight_valid
            && self.font_revision == font_revision
            && self.pixels_per_point_bits == ppp_bits
            && self.wrap_width_bits == wrap_width_bits
            && let Some(galley) = &self.galley
        {
            if content_rev.is_some() {
                self.content_rev = content_rev;
            }
            return Arc::clone(galley);
        }

        let mut job = if highlight_valid && let Some(galley) = &self.galley {
            // Highlighting inputs are unchanged; reuse the highlighted LayoutJob and only
            // re-run text layout (e.g. when resizing a wrapped editor or changing zoom/fonts).
            (*galley.job).clone()
        } else {
            let (job, spans) = match syntax {
                SliceSyntax::File(SyntaxKind::Http) => crate::highlight::http_layout_with_spans(
                    content,
                    font.clone(),
                    dark,
                    known,
                    responses,
                ),
                SliceSyntax::File(SyntaxKind::Env) => {
                    crate::highlight::env_layout_with_spans(content, font.clone(), dark, known)
                }
                SliceSyntax::File(SyntaxKind::Js) => {
                    crate::highlight::js_layout_with_spans(content, font.clone(), dark)
                }
                SliceSyntax::File(SyntaxKind::Plain) => (
                    crate::highlight::plain_layout(content, font.clone(), dark),
                    Vec::new(),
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
        job.wrap.max_width = wrap_width.unwrap_or(f32::INFINITY);
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        self.row_logical_lines = if wrap_width.is_some() {
            compute_row_logical_lines(&galley)
        } else {
            Vec::new()
        };
        self.row_byte_starts = compute_row_byte_starts(&galley);
        self.galley = Some(Arc::clone(&galley));
        self.content_rev = content_rev;
        self.font_revision = font_revision;
        self.pixels_per_point_bits = ppp_bits;
        self.wrap_width_bits = wrap_width_bits;
        if !highlight_valid {
            self.logical_line_count = content.bytes().filter(|&b| b == b'\n').count() + 1;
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
    pub content_rev: Option<u64>,
    pub known: Option<&'a BTreeSet<String>>,
    pub known_rev: Option<u64>,
    pub responses: Option<ResponseHighlightContext<'a>>,
    pub responses_rev: Option<u64>,
    pub first_line_number: usize,
    pub desired_rows: usize,
    pub min_gutter_digits: usize,
    pub show_line_numbers: bool,
    pub word_wrap: bool,
    pub hint_text: Option<&'a str>,
    pub frame: bool,
}

/// Map a 0-based logical line number to the visual row index in `galley` where that
/// logical line begins (handles both wrapped and unwrapped galleys).
pub fn logical_line_row(galley: &egui::Galley, logical_line: usize) -> Option<usize> {
    if logical_line == 0 {
        return (!galley.rows.is_empty()).then_some(0);
    }
    let mut current_line = 0;
    for (index, row) in galley.rows.iter().enumerate() {
        if row.ends_with_newline {
            current_line += 1;
            if current_line == logical_line {
                let next = index + 1;
                return (next < galley.rows.len()).then_some(next);
            }
        }
    }
    None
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
    known.extend(posterman_core::env::file_variable_names_lossy(full_text));
    Some(known)
}

struct LayoutRequest<'a> {
    content: &'a str,
    content_rev: Option<u64>,
    font: &'a FontId,
    dark: bool,
    syntax: &'a SliceSyntax,
    wrap_width: Option<f32>,
    known: Option<&'a BTreeSet<String>>,
    known_rev: Option<u64>,
    responses: Option<ResponseHighlightContext<'a>>,
    responses_rev: Option<u64>,
}

/// Variable and cached-response snapshots used for syntax highlighting in [`show`].
#[derive(Default)]
pub struct EditorHighlightContext<'a> {
    pub known: Option<&'a BTreeSet<String>>,
    pub known_rev: Option<u64>,
    pub cached_responses: Option<&'a BTreeSet<(PathBuf, String)>>,
    pub responses_rev: Option<u64>,
    pub word_wrap: bool,
}
/// Full-file code editor with syntax highlighting, optional soft word wrap, and a
/// line-number gutter anchored to the TextEdit's actual galley rows.
///
/// `highlight.known` is the pre-merged disk, process, and file variable snapshot (`None` means
/// the environment snapshot failed to load, so unknown names are not painted red).
pub fn show(
    ui: &mut egui::Ui,
    buffer: &mut EditorBuffer,
    cache: &mut HighlightCache,
    id: egui::Id,
    highlight: EditorHighlightContext<'_>,
) -> egui::text_edit::TextEditOutput {
    let kind = buffer.syntax_kind();
    let buffer_rev = buffer.revision();
    let output = buffer.edit_text_if_changed(|path, text| {
        let responses =
            highlight
                .cached_responses
                .map(|cached_responses| ResponseHighlightContext {
                    current_file: path,
                    cached_responses,
                });
        let output = show_slice(
            ui,
            text,
            cache,
            SliceConfig {
                syntax: SliceSyntax::File(kind),
                id,
                content_rev: Some(buffer_rev),
                known: highlight.known,
                known_rev: highlight.known_rev,
                responses,
                responses_rev: highlight.responses_rev,
                first_line_number: 1,
                desired_rows: 30,
                min_gutter_digits: 1,
                show_line_numbers: true,
                word_wrap: highlight.word_wrap,
                hint_text: None,
                frame: true,
            },
        );
        let changed = output.response.changed();
        (output, changed)
    });
    if output.response.changed() {
        cache.sync_content_rev(&output.galley, buffer.revision());
    }
    output
}

/// Full-file code editor with syntax highlighting and hover tooltips for `{{variable}}`
/// placeholders (shared by Raw view and the Cards raw-fallback editor).
pub fn show_with_tooltip(
    ui: &mut egui::Ui,
    buffer: &mut EditorBuffer,
    cache: &mut HighlightCache,
    id: egui::Id,
    highlight: EditorHighlightContext<'_>,
    variables: Option<&crate::variable_tooltip::LazyVariables>,
) -> egui::text_edit::TextEditOutput {
    let cached_responses = highlight.cached_responses;
    let is_js = buffer.syntax_kind() == SyntaxKind::Js;
    let output = show(ui, buffer, cache, id, highlight);
    if is_js {
        crate::js_tooltip::show(ui, &output, cache, buffer.text());
    } else if let (Some(variables), Some(cached_responses)) = (variables, cached_responses) {
        crate::variable_tooltip::show(
            ui,
            &output,
            cache,
            buffer.text(),
            crate::variable_tooltip::VariableTooltip {
                variables,
                file_source: buffer.text(),
                current_file: buffer.path(),
                cached_responses,
            },
        );
    }
    output
}

/// Render a syntax-highlighted `TextEdit` over an arbitrary `TextBuffer`, optionally with
/// line numbers (used by full-file Raw view and expanded collapsible request/preamble cards).
pub fn show_slice<T: egui::TextBuffer>(
    ui: &mut egui::Ui,
    text: &mut T,
    cache: &mut HighlightCache,
    config: SliceConfig<'_>,
) -> egui::text_edit::TextEditOutput {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let dark = ui.visuals().dark_mode;
    let syntax = config.syntax;
    let word_wrap = config.word_wrap;
    let show_edit = |ui: &mut egui::Ui, text: &mut T, cache: &mut HighlightCache| {
        let mut first_layouter_call = true;
        let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, width: f32| {
            // `TextEdit::show` may invoke `layouter` a second time in the same frame after
            // mutating `text` in-place; only the first call matches the pre-edit `content_rev`.
            let content_rev = if first_layouter_call {
                first_layouter_call = false;
                config.content_rev
            } else {
                None
            };
            let wrap_width = word_wrap.then(|| quantize_wrap_width(width));
            cache.layout_cached(
                ui,
                LayoutRequest {
                    content: buf.as_str(),
                    content_rev,
                    font: &font,
                    dark,
                    syntax: &syntax,
                    wrap_width,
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
            .layouter(&mut layouter);
        if !config.frame {
            edit = edit.frame(egui::Frame::NONE);
        }
        if let Some(hint) = config.hint_text {
            edit = edit.hint_text(hint);
        }
        edit.show(ui)
    };

    if !config.show_line_numbers {
        return show_edit(ui, text, cache);
    }

    let line_count = cache
        .logical_line_count_for(config.content_rev, text.as_str().len())
        .unwrap_or_else(|| text.as_str().bytes().filter(|&byte| byte == b'\n').count() + 1);
    let max_line = config.first_line_number + line_count.saturating_sub(1);
    let digits = (max_line.max(1).ilog10() as usize + 1).max(config.min_gutter_digits);
    let gutter_width = ui.fonts_mut(|fonts| fonts.glyph_width(&font, '0')) * digits as f32 + 16.0;

    ui.horizontal_top(|ui| {
        let (_, gutter) = ui.allocate_space(egui::vec2(gutter_width, 0.0));
        let output = show_edit(ui, text, cache);
        let clip_y = ui.clip_rect().y_range();
        let galley_y = output.galley_pos.y;
        let first_visible = output
            .galley
            .rows
            .partition_point(|row| galley_y + row.rect().bottom() < clip_y.min);
        let gutter_color = crate::theme::Palette::of(ui.ctx()).gutter_line_number();
        let use_cached_rows = word_wrap
            && cache
                .galley
                .as_ref()
                .is_some_and(|cached| Arc::ptr_eq(cached, &output.galley))
            && cache.row_logical_lines.len() == output.galley.rows.len();
        if use_cached_rows {
            for (index, row) in output.galley.rows.iter().enumerate().skip(first_visible) {
                let row_rect = row.rect();
                if galley_y + row_rect.top() > clip_y.max {
                    break;
                }
                if let Some(logical_line) = cache.row_logical_lines[index]
                    && galley_y + row_rect.bottom() >= clip_y.min
                {
                    let y = galley_y + row_rect.center().y;
                    ui.painter().text(
                        egui::pos2(gutter.right() - 6.0, y),
                        egui::Align2::RIGHT_CENTER,
                        (config.first_line_number + logical_line).to_string(),
                        font.clone(),
                        gutter_color,
                    );
                }
            }
        } else {
            let mut line_num = if word_wrap {
                config.first_line_number
                    + output.galley.rows[..first_visible]
                        .iter()
                        .filter(|row| row.ends_with_newline)
                        .count()
            } else {
                config.first_line_number + first_visible
            };
            for (index, row) in output.galley.rows.iter().enumerate().skip(first_visible) {
                let row_rect = row.rect();
                if galley_y + row_rect.top() > clip_y.max {
                    break;
                }
                let starts_logical_line =
                    !word_wrap || index == 0 || output.galley.rows[index - 1].ends_with_newline;
                if starts_logical_line && galley_y + row_rect.bottom() >= clip_y.min {
                    let y = galley_y + row_rect.center().y;
                    ui.painter().text(
                        egui::pos2(gutter.right() - 6.0, y),
                        egui::Align2::RIGHT_CENTER,
                        line_num.to_string(),
                        font.clone(),
                        gutter_color,
                    );
                }
                if !word_wrap || row.ends_with_newline {
                    line_num += 1;
                }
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
                content_rev: None,
                font: &font,
                dark,
                syntax: &syntax,
                wrap_width: None,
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
                        egui::Id::unique("test"),
                        EditorHighlightContext::default(),
                    );
                    assert_eq!(output.galley.rows.len(), 4);
                });
            },
        )
        .textures_delta
        .clear();
        assert_eq!(buffer.text(), text);
        assert!(!buffer.is_dirty());
    }

    #[test]
    fn editor_word_wrap_wraps_long_lines_and_maps_logical_lines() {
        let dir = tempfile::tempdir().unwrap();
        let text = format!(
            "### Test\nGET http://localhost/{}\nX-Test: 1\n",
            "x".repeat(300)
        );
        fs::write(dir.path().join("test.http"), &text).unwrap();
        let mut buffer = EditorBuffer::load(dir.path(), Path::new("test.http")).unwrap();
        let mut cache = HighlightCache::default();
        let ctx = egui::Context::default();
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 300.0),
            )),
            ..Default::default()
        };

        let mut wrapped_rows = 0;
        let mut wrapped_width = 0.0;
        let mut line0_row = None;
        let mut line1_row = None;
        let mut line2_row = None;
        let mut galley_at_400 = None;
        ctx.run_ui(input(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let output = show(
                    ui,
                    &mut buffer,
                    &mut cache,
                    egui::Id::unique("test_wrap"),
                    EditorHighlightContext {
                        word_wrap: true,
                        ..EditorHighlightContext::default()
                    },
                );
                wrapped_rows = output.galley.rows.len();
                wrapped_width = output.galley.size().x;
                line0_row = logical_line_row(&output.galley, 0);
                line1_row = logical_line_row(&output.galley, 1);
                line2_row = logical_line_row(&output.galley, 2);
                galley_at_400 = Some(Arc::clone(&output.galley));
            });
        })
        .textures_delta
        .clear();

        assert_eq!(cache.highlight_count, 1);
        assert!(
            wrapped_rows > 4,
            "long line should wrap into multiple visual rows, got {wrapped_rows}"
        );
        assert!(
            wrapped_width <= 400.0,
            "wrapped galley should fit within viewport width, got {wrapped_width}"
        );
        assert_eq!(line0_row, Some(0));
        assert_eq!(line1_row, Some(1));
        assert!(
            line2_row.is_some_and(|row| row > 2),
            "logical line 2 should start after wrapped continuation rows of line 1, got {line2_row:?}"
        );
        assert_eq!(cache.row_logical_lines.len(), wrapped_rows);
        assert_eq!(cache.row_logical_lines[0], Some(0));
        assert_eq!(cache.row_logical_lines[1], Some(1));
        assert_eq!(cache.row_logical_lines[2], None);
        assert_eq!(cache.row_logical_lines[line2_row.unwrap()], Some(2));

        // Sub-point width jitter quantizes to the same whole-point width and reuses the galley.
        let mut galley_jitter = None;
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.4, 300.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let output = show(
                        ui,
                        &mut buffer,
                        &mut cache,
                        egui::Id::unique("test_wrap"),
                        EditorHighlightContext {
                            word_wrap: true,
                            ..EditorHighlightContext::default()
                        },
                    );
                    galley_jitter = Some(Arc::clone(&output.galley));
                });
            },
        )
        .textures_delta
        .clear();
        assert_eq!(cache.highlight_count, 1);
        assert!(Arc::ptr_eq(
            galley_at_400.as_ref().unwrap(),
            galley_jitter.as_ref().unwrap()
        ));

        // Resizing narrower re-lays out the galley without re-highlighting.
        let mut narrower_rows = 0;
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(220.0, 300.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let output = show(
                        ui,
                        &mut buffer,
                        &mut cache,
                        egui::Id::unique("test_wrap"),
                        EditorHighlightContext {
                            word_wrap: true,
                            ..EditorHighlightContext::default()
                        },
                    );
                    narrower_rows = output.galley.rows.len();
                });
            },
        )
        .textures_delta
        .clear();
        assert_eq!(cache.highlight_count, 1);
        assert!(
            narrower_rows > wrapped_rows,
            "narrower viewport should wrap into more rows ({narrower_rows} vs {wrapped_rows})"
        );
        assert_eq!(cache.row_logical_lines.len(), narrower_rows);

        // Disabling word wrap re-lays out to 1 visual row per line without re-highlighting.
        let mut unwrapped_rows = 0;
        ctx.run_ui(input(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let output = show(
                    ui,
                    &mut buffer,
                    &mut cache,
                    egui::Id::unique("test_wrap"),
                    EditorHighlightContext {
                        word_wrap: false,
                        ..EditorHighlightContext::default()
                    },
                );
                unwrapped_rows = output.galley.rows.len();
            });
        })
        .textures_delta
        .clear();
        assert_eq!(cache.highlight_count, 1);
        assert_eq!(unwrapped_rows, 4);
        assert!(cache.row_logical_lines.is_empty());
        // Trailing empty line (line 3 after final `\n`) and out-of-range lines.
        let mut trailing_line_row = None;
        let mut oob_line_row = None;
        ctx.run_ui(input(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let output = show(
                    ui,
                    &mut buffer,
                    &mut cache,
                    egui::Id::unique("test_wrap"),
                    EditorHighlightContext {
                        word_wrap: false,
                        ..EditorHighlightContext::default()
                    },
                );
                trailing_line_row = logical_line_row(&output.galley, 3);
                oob_line_row = logical_line_row(&output.galley, 4);
            });
        })
        .textures_delta
        .clear();
        assert_eq!(trailing_line_row, Some(3));
        assert_eq!(oob_line_row, None);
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
                                multipart_boundary: None,
                            },
                            id: egui::Id::unique("with_gutter"),
                            content_rev: None,
                            known: None,
                            known_rev: None,
                            responses: None,
                            responses_rev: None,
                            first_line_number: 1,
                            desired_rows: 3,
                            min_gutter_digits: 2,
                            show_line_numbers: true,
                            word_wrap: false,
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
                                multipart_boundary: None,
                            },
                            id: egui::Id::unique("without_gutter"),
                            content_rev: None,
                            known: None,
                            known_rev: None,
                            responses: None,
                            responses_rev: None,
                            first_line_number: 1,
                            desired_rows: 3,
                            min_gutter_digits: 2,
                            show_line_numbers: false,
                            word_wrap: false,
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
                            syntax: SliceSyntax::File(SyntaxKind::Http),
                            id: egui::Id::unique("cached_slice"),
                            content_rev: None,
                            known: Some(&known),
                            known_rev: Some(known_rev),
                            responses: None,
                            responses_rev: Some(0),
                            first_line_number: 1,
                            desired_rows: 2,
                            min_gutter_digits: 1,
                            show_line_numbers: false,
                            word_wrap: false,
                            hint_text: None,
                            frame: false,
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
    fn highlight_cache_tracks_buffer_rev_line_count_and_row_byte_starts() {
        let dir = tempfile::tempdir().unwrap();
        let text = "### Café\nGET https://{{host}}/🚀\nX-Test: 1\n";
        fs::write(dir.path().join("utf8.http"), text).unwrap();
        let mut buffer = EditorBuffer::load(dir.path(), Path::new("utf8.http")).unwrap();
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
                let out = show(
                    ui,
                    &mut buffer,
                    &mut cache,
                    egui::Id::unique("rev_test"),
                    EditorHighlightContext::default(),
                );
                first_galley = Some(Arc::clone(&out.galley));
            });
        })
        .textures_delta
        .clear();

        assert_eq!(cache.highlight_count, 1);
        assert_eq!(
            cache.logical_line_count_for(Some(buffer.revision()), buffer.text().len()),
            Some(4)
        );
        assert!(cache.matches_galley(first_galley.as_ref().unwrap()));
        // Row 0: "### Café\n" (10 bytes: 'é' is 2 bytes)
        // Row 1: "GET https://{{host}}/🚀\n" (26 bytes: '🚀' is 4 bytes)
        // Row 2: "X-Test: 1\n" (10 bytes)
        // Row 3: "" (trailing empty line)
        assert_eq!(cache.row_byte_start(0), Some(0));
        assert_eq!(cache.row_byte_start(1), Some("### Café\n".len()));
        assert_eq!(
            cache.row_byte_start(2),
            Some("### Café\nGET https://{{host}}/🚀\n".len())
        );
        assert_eq!(cache.row_byte_start(3), Some(text.len()));

        // Second frame with same revision reuses the exact galley Arc without re-highlighting.
        let mut second_galley = None;
        ctx.run_ui(input(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let out = show(
                    ui,
                    &mut buffer,
                    &mut cache,
                    egui::Id::unique("rev_test"),
                    EditorHighlightContext::default(),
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

        // Mutating the buffer bumps revision and updates cached line count and galley.
        buffer.set_text("GET https://{{host}}\n");
        let mut third_galley = None;
        ctx.run_ui(input(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let out = show(
                    ui,
                    &mut buffer,
                    &mut cache,
                    egui::Id::unique("rev_test"),
                    EditorHighlightContext::default(),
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
        assert_eq!(
            cache.logical_line_count_for(Some(buffer.revision()), buffer.text().len()),
            Some(2)
        );
    }
}
