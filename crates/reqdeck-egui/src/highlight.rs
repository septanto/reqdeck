use crate::theme::{SyntaxPalette, code_line_height};
use eframe::egui::{Color32, FontId, Stroke, TextFormat, text::LayoutJob};
use reqdeck_core::highlight::{
    ResponseHighlightContext, Span, TokenKind, body_spans_with_multipart,
    http_spans_with_responses, variable_spans_with_responses,
};
use std::{collections::BTreeSet, path::PathBuf};

/// Cached variable-name and response-cache dependency metadata shared by [`crate::editor::HighlightCache`]
/// and [`crate::code_editor::galley_cache::LineGalleyCache`].
#[derive(Default)]
pub(crate) struct HighlightDepsCache {
    trust_known: bool,
    known_rev: Option<u64>,
    known: BTreeSet<String>,
    responses_rev: Option<u64>,
    current_file: Option<PathBuf>,
    cached_responses: BTreeSet<(PathBuf, String)>,
}

impl HighlightDepsCache {
    pub(crate) fn matches(
        &self,
        known: Option<&BTreeSet<String>>,
        known_rev: Option<u64>,
        responses: Option<ResponseHighlightContext<'_>>,
        responses_rev: Option<u64>,
    ) -> bool {
        let trust_known = known.is_some();
        let known_changed = match (known_rev, self.known_rev) {
            (Some(rev), Some(cached)) => rev != cached || self.trust_known != trust_known,
            (None, None) => match known {
                Some(k) => !self.trust_known || &self.known != k,
                None => self.trust_known,
            },
            _ => true,
        };
        if known_changed {
            return false;
        }
        let responses_changed = match (responses_rev, self.responses_rev) {
            (Some(rev), Some(cached)) => {
                rev != cached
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
        !responses_changed
    }

    pub(crate) fn update(
        &mut self,
        known: Option<&BTreeSet<String>>,
        known_rev: Option<u64>,
        responses: Option<ResponseHighlightContext<'_>>,
        responses_rev: Option<u64>,
    ) {
        self.trust_known = known.is_some();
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
}

fn plain_format(palette: &SyntaxPalette, font: &FontId) -> TextFormat {
    TextFormat {
        line_height: Some(code_line_height(font)),
        ..TextFormat::simple(font.clone(), palette.plain)
    }
}

fn token_format(
    palette: &SyntaxPalette,
    font: &FontId,
    kind: TokenKind,
    italic_comments: bool,
) -> TextFormat {
    let color = match kind {
        TokenKind::Plain => palette.plain,
        TokenKind::Comment => palette.comment,
        TokenKind::Separator => palette.separator,
        TokenKind::Method => palette.method,
        TokenKind::Url => palette.url,
        TokenKind::Header => palette.header,
        TokenKind::Variable => palette.variable,
        TokenKind::MissingVariable => palette.variable,
        TokenKind::String => palette.string,
        TokenKind::Number => palette.number,
    };
    let mut style = TextFormat {
        font_id: font.clone(),
        color,
        line_height: Some(code_line_height(font)),
        ..Default::default()
    };
    if kind == TokenKind::Comment && italic_comments {
        style.italics = true;
    }
    if kind == TokenKind::MissingVariable {
        style.underline = Stroke::new(1.5_f32, palette.missing);
    }
    style
}

/// Append syntax-highlighted `spans` overlapping `range` of `text` into `job`, filling
/// any gaps with `palette.plain`.
pub fn append_spans(
    job: &mut LayoutJob,
    text: &str,
    spans: &[Span],
    range: std::ops::Range<usize>,
    font: &FontId,
    palette: &SyntaxPalette,
    italic_comments: bool,
) {
    let mut cursor = range.start;
    let start_index = spans.partition_point(|span| span.range.end <= range.start);
    for span in &spans[start_index..] {
        if span.range.start >= range.end {
            break;
        }
        let start = span.range.start.max(range.start);
        let end = span.range.end.min(range.end);
        if start > cursor {
            job.append(&text[cursor..start], 0.0, plain_format(palette, font));
        }
        if start < end {
            job.append(
                &text[start..end],
                0.0,
                token_format(palette, font, span.kind, italic_comments),
            );
        }
        cursor = end;
    }
    if cursor < range.end {
        job.append(&text[cursor..range.end], 0.0, plain_format(palette, font));
    }
}

fn spans_to_layout(
    text: &str,
    spans: &[Span],
    font: &FontId,
    dark: bool,
    italic_comments: bool,
) -> LayoutJob {
    let palette = SyntaxPalette::new(dark);
    let mut job = LayoutJob::default();
    job.text.reserve(text.len());
    job.sections.reserve(spans.len());
    append_spans(
        &mut job,
        text,
        spans,
        0..text.len(),
        font,
        &palette,
        italic_comments,
    );
    job
}

pub fn http_layout_with_spans(
    text: &str,
    font: FontId,
    dark: bool,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) -> (LayoutJob, Vec<Span>) {
    let spans = http_spans_with_responses(text, known, responses);
    let job = spans_to_layout(text, &spans, &font, dark, true);
    (job, spans)
}

#[derive(Clone, Copy)]
pub struct JsonColors {
    pub key: Color32,
    pub string: Color32,
    pub number: Color32,
    pub keyword: Color32,
    pub plain: Color32,
}

pub fn json_colors(dark: bool) -> JsonColors {
    let palette = SyntaxPalette::new(dark);
    JsonColors {
        key: palette.header,
        string: palette.string,
        number: palette.number,
        keyword: palette.number,
        plain: palette.plain,
    }
}

pub fn body_layout_with_spans(
    text: &str,
    font: FontId,
    dark: bool,
    json_content_type: Option<bool>,
    multipart_boundary: Option<&str>,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) -> (LayoutJob, Vec<Span>) {
    let spans = body_spans_with_multipart(
        text,
        json_content_type,
        multipart_boundary,
        known,
        responses,
    );
    let job = spans_to_layout(text, &spans, &font, dark, false);
    (job, spans)
}

pub fn variable_layout_with_spans(
    text: &str,
    font: FontId,
    dark: bool,
    base_kind: TokenKind,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) -> (LayoutJob, Vec<Span>) {
    let spans = variable_spans_with_responses(text, base_kind, known, responses);
    let job = spans_to_layout(text, &spans, &font, dark, false);
    (job, spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http_layout(
        text: &str,
        font: FontId,
        dark: bool,
        known: Option<&BTreeSet<String>>,
        responses: Option<ResponseHighlightContext<'_>>,
    ) -> LayoutJob {
        http_layout_with_spans(text, font, dark, known, responses).0
    }

    fn env_layout(
        text: &str,
        font: FontId,
        dark: bool,
        known: Option<&BTreeSet<String>>,
    ) -> LayoutJob {
        let spans = reqdeck_core::highlight::env_spans(text, known);
        spans_to_layout(text, &spans, &font, dark, false)
    }

    fn json_layout(text: &str, font: FontId, dark: bool) -> LayoutJob {
        let spans = reqdeck_core::highlight::json_spans(text);
        spans_to_layout(text, &spans, &font, dark, false)
    }

    #[test]
    fn maps_spans_to_colors_and_underlines_missing_variables() {
        let text = "# comment\nGET {{known}}/{{missing}}\n";
        let known = BTreeSet::from(["known".into()]);
        let job = http_layout(text, FontId::monospace(14.0), true, Some(&known), None);
        assert_eq!(job.text, text);
        let palette = SyntaxPalette::new(true);
        let format_at = |offset: usize| {
            let index = eframe::egui::text::ByteIndex(offset);
            job.sections
                .iter()
                .find(|section| section.byte_range.contains(&index))
                .unwrap()
                .format
                .clone()
        };
        let comment = format_at(text.find("# comment").unwrap());
        assert_eq!(comment.color, palette.comment);
        assert!(comment.italics);
        let known_var = format_at(text.find("{{known}}").unwrap());
        assert_eq!(known_var.color, palette.variable);
        assert_eq!(known_var.underline, Stroke::NONE);
        let missing = format_at(text.find("{{missing}}").unwrap());
        assert_eq!(missing.color, palette.variable);
        assert_eq!(missing.underline.color, palette.missing);
    }

    #[test]
    fn layouts_reproduce_source_text() {
        let http = "GET {{base}}/users\n  ?id={{id}}\n";
        let env = "KEY=value\n# comment\n";
        let json = r#"{"a":1,"b":"x"}"#;
        let font = FontId::monospace(14.0);
        assert_eq!(http_layout(http, font.clone(), true, None, None).text, http);
        assert_eq!(env_layout(env, font.clone(), false, None).text, env);
        assert_eq!(json_layout(json, font, true).text, json);
    }
}
