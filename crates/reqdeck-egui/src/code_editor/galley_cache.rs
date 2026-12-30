use crate::theme::{SyntaxPalette, code_line_height};
use eframe::egui::{self, FontId, text::LayoutJob};
use reqdeck_core::{
    editor::SyntaxKind,
    highlight::{ResponseHighlightContext, Span, env_spans, http_spans_with_responses, js_spans},
};
use std::{
    collections::{BTreeSet, HashMap},
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    path::PathBuf,
    sync::Arc,
};

/// Syntax palette tuned for the code editor (uncolored URLs so method & vars stand out).
pub(super) fn editor_syntax_palette(dark: bool) -> SyntaxPalette {
    let mut palette = SyntaxPalette::new(dark);
    palette.url = palette.plain;
    palette
}

/// Whether comments are rendered in italics for `syntax` inside the code editor.
pub(super) fn editor_italic_comments(syntax: SyntaxKind) -> bool {
    syntax == SyntaxKind::Js
}

/// Maximum number of per-line galleys retained in memory before evicting oldest entries.
const MAX_CACHED_LINES: usize = 1024;
/// Number of entries kept after eviction so we don't thrash on every frame.
const EVICT_TARGET_LINES: usize = 768;

/// Cached shaped galley for a single logical line.
#[derive(Clone)]
pub struct CachedLineGalley {
    pub galley: Arc<egui::Galley>,
    pub height: f32,
    pub width: f32,
    last_used_frame: u64,
}

/// Inputs that govern full-file syntax lexing (independent of viewport width or scroll).
pub struct LexRequest<'a> {
    pub text: &'a str,
    pub buffer_rev: u64,
    pub syntax: SyntaxKind,
    pub known: Option<&'a BTreeSet<String>>,
    pub known_rev: Option<u64>,
    pub responses: Option<ResponseHighlightContext<'a>>,
    pub responses_rev: Option<u64>,
}

/// Style parameters passed to [`LineGalleyCache::get_or_shape`].
#[derive(Clone, Copy)]
pub struct LineShapeStyle<'a> {
    pub font: &'a FontId,
    pub dark: bool,
    pub wrap_width: Option<f32>,
    pub syntax: SyntaxKind,
}

/// Style/rendering parameters that govern per-line `Galley` shaping.
#[derive(Clone, PartialEq)]
struct ShapeKey {
    font: FontId,
    font_revision: u64,
    pixels_per_point_bits: u32,
    dark: bool,
    wrap_width_bits: Option<u32>,
    syntax: SyntaxKind,
}

/// Retained full-file span cache + bounded per-line `Arc<egui::Galley>` cache.
///
/// Full-file lexing runs once per `(buffer_rev, syntax, known_rev, responses_rev)` so
/// multi-line constructs (JS block comments, template literals, `.http` bodies) stay
/// exact, while shaping only runs for lines actually requested (visible viewport lines).
#[derive(Default)]
pub struct LineGalleyCache {
    // Full-file lex cache metadata
    spans: Vec<Span>,
    lex_buffer_rev: Option<u64>,
    lex_text_len: usize,
    lex_syntax: SyntaxKind,
    lex_trust_known: bool,
    lex_known_rev: Option<u64>,
    lex_known: BTreeSet<String>,
    lex_responses_rev: Option<u64>,
    lex_current_file: Option<PathBuf>,
    lex_cached_responses: BTreeSet<(PathBuf, String)>,

    // Per-line galley cache
    shape_key: Option<ShapeKey>,
    lines: HashMap<u64, CachedLineGalley>,
    frame_counter: u64,

    #[cfg(test)]
    pub(crate) lex_count: usize,
    #[cfg(test)]
    pub(crate) shape_count: usize,
}

pub fn quantize_wrap_width(width: f32) -> f32 {
    if width.is_finite() {
        width.max(40.0).floor()
    } else {
        f32::INFINITY
    }
}

impl LineGalleyCache {
    /// Drop all cached spans and line galleys (e.g. on workspace or file switch).
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Advance internal frame clock for LRU eviction. Call once per frame before shaping lines.
    pub fn begin_frame(&mut self) {
        self.frame_counter = self.frame_counter.wrapping_add(1);
    }

    /// Retained token spans matching the last [`Self::sync_lex`] call.
    pub fn spans(&self) -> &[Span] {
        &self.spans
    }

    /// Binary-search the retained highlight span covering `byte_offset`, if any.
    pub fn span_at_byte(&self, byte_offset: usize) -> Option<&Span> {
        reqdeck_core::highlight::span_at_byte(&self.spans, byte_offset).map(|(_, span)| span)
    }

    /// Ensure full-file syntax spans are up to date for `req`.
    pub fn sync_lex(&mut self, req: LexRequest<'_>) {
        let trust_known = req.known.is_some();
        let known_changed = match (req.known_rev, self.lex_known_rev) {
            (Some(rev), Some(cached)) => rev != cached || self.lex_trust_known != trust_known,
            (None, None) => match req.known {
                Some(k) => !self.lex_trust_known || &self.lex_known != k,
                None => self.lex_trust_known,
            },
            _ => true,
        };
        let responses_changed = match (req.responses_rev, self.lex_responses_rev) {
            (Some(rev), Some(cached)) => {
                rev != cached
                    || self.lex_current_file.as_deref() != req.responses.map(|ctx| ctx.current_file)
            }
            (None, None) => match req.responses {
                Some(ctx) => {
                    self.lex_current_file.as_deref() != Some(ctx.current_file)
                        || &self.lex_cached_responses != ctx.cached_responses
                }
                None => self.lex_current_file.is_some() || !self.lex_cached_responses.is_empty(),
            },
            _ => true,
        };

        let valid = self.lex_buffer_rev == Some(req.buffer_rev)
            && self.lex_text_len == req.text.len()
            && self.lex_syntax == req.syntax
            && !known_changed
            && !responses_changed;
        if valid {
            return;
        }

        self.spans = match req.syntax {
            SyntaxKind::Http => http_spans_with_responses(req.text, req.known, req.responses),
            SyntaxKind::Env => env_spans(req.text, req.known),
            SyntaxKind::Js => js_spans(req.text),
            SyntaxKind::Plain => Vec::new(),
        };
        self.lex_buffer_rev = Some(req.buffer_rev);
        self.lex_text_len = req.text.len();
        self.lex_syntax = req.syntax;
        self.lex_trust_known = trust_known;
        self.lex_known_rev = req.known_rev;
        if req.known_rev.is_some() {
            self.lex_known.clear();
        } else if let Some(known) = req.known {
            self.lex_known.clone_from(known);
        } else {
            self.lex_known.clear();
        }
        self.lex_responses_rev = req.responses_rev;
        if let Some(ctx) = req.responses {
            self.lex_current_file = Some(ctx.current_file.to_path_buf());
            if req.responses_rev.is_some() {
                self.lex_cached_responses.clear();
            } else {
                self.lex_cached_responses.clone_from(ctx.cached_responses);
            }
        } else {
            self.lex_current_file = None;
            self.lex_cached_responses.clear();
        }

        #[cfg(test)]
        {
            self.lex_count += 1;
        }
    }

    /// Ensure per-line galley cache matches the current style/font/wrap parameters.
    pub fn sync_style(
        &mut self,
        ctx: &egui::Context,
        font: &FontId,
        dark: bool,
        wrap_width: Option<f32>,
        syntax: SyntaxKind,
    ) {
        let key = ShapeKey {
            font: font.clone(),
            font_revision: crate::fonts::revision(ctx),
            pixels_per_point_bits: ctx.pixels_per_point().to_bits(),
            dark,
            wrap_width_bits: wrap_width.map(quantize_wrap_width).map(f32::to_bits),
            syntax,
        };
        if self.shape_key.as_ref() == Some(&key) {
            return;
        }
        self.shape_key = Some(key);
        self.lines.clear();
    }

    /// Fetch or shape the cached [`CachedLineGalley`] for `line_range` (excluding trailing `\n`).
    pub fn get_or_shape(
        &mut self,
        ui: &egui::Ui,
        text: &str,
        line_range: Range<usize>,
        style: LineShapeStyle<'_>,
    ) -> CachedLineGalley {
        let LineShapeStyle {
            font,
            dark,
            wrap_width,
            syntax,
        } = style;
        let key = hash_line_key(text, &self.spans, line_range.clone());
        let frame = self.frame_counter;
        if let Some(entry) = self.lines.get_mut(&key) {
            entry.last_used_frame = frame;
            return entry.clone();
        }

        let palette = editor_syntax_palette(dark);
        let italic_comments = editor_italic_comments(syntax);
        let mut job = LayoutJob::default();
        job.wrap.max_width = wrap_width.map(quantize_wrap_width).unwrap_or(f32::INFINITY);
        if line_range.is_empty() {
            // Shape a single empty section so `galley.size().y` matches the font row height.
            job.append(
                "",
                0.0,
                egui::TextFormat {
                    line_height: Some(code_line_height(font)),
                    ..egui::TextFormat::simple(font.clone(), palette.plain)
                },
            );
        } else {
            crate::highlight::append_spans(
                &mut job,
                text,
                &self.spans,
                line_range,
                font,
                &palette,
                italic_comments,
            );
        }

        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        let row_height = code_line_height(font);
        let size = galley.size();
        let entry = CachedLineGalley {
            height: size.y.max(row_height),
            width: size.x,
            galley,
            last_used_frame: frame,
        };

        #[cfg(test)]
        {
            self.shape_count += 1;
        }

        self.lines.insert(key, entry.clone());
        if self.lines.len() > MAX_CACHED_LINES {
            self.evict_oldest();
        }
        entry
    }

    /// Number of currently cached line galleys.
    #[cfg(test)]
    pub(crate) fn cached_line_count(&self) -> usize {
        self.lines.len()
    }

    fn evict_oldest(&mut self) {
        let mut entries: Vec<(u64, u64)> = self
            .lines
            .iter()
            .map(|(&k, v)| (k, v.last_used_frame))
            .collect();
        entries.sort_unstable_by_key(|&(_, last_used)| last_used);
        let drop_count = entries.len().saturating_sub(EVICT_TARGET_LINES);
        for (key, _) in entries.into_iter().take(drop_count) {
            self.lines.remove(&key);
        }
    }
}

/// Content-based cache key combining the line's text and the relative ranges/kinds of
/// syntax spans overlapping that line. Shifting line indices above does not invalidate this key.
fn hash_line_key(text: &str, spans: &[Span], line_range: Range<usize>) -> u64 {
    let mut hasher = DefaultHasher::new();
    text[line_range.clone()].hash(&mut hasher);
    let start_idx = spans.partition_point(|span| span.range.end <= line_range.start);
    for span in &spans[start_idx..] {
        if span.range.start >= line_range.end {
            break;
        }
        let rel_start = span.range.start.saturating_sub(line_range.start);
        let rel_end = span.range.end.min(line_range.end) - line_range.start;
        rel_start.hash(&mut hasher);
        rel_end.hash(&mut hasher);
        std::mem::discriminant(&span.kind).hash(&mut hasher);
    }
    hasher.finish()
}
