use crate::theme::SyntaxPalette;
use eframe::egui::{Color32, FontId, Stroke, TextFormat, text::LayoutJob};
use posterman_core::highlight::{
    ResponseHighlightContext, Span, TokenKind, body_spans_with_responses, env_spans,
    http_spans_with_responses, js_spans, variable_spans_with_responses,
};
use std::collections::BTreeSet;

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
        TokenKind::MissingVariable => palette.missing,
        TokenKind::String => palette.string,
        TokenKind::Number => palette.number,
    };
    let mut style = TextFormat {
        font_id: font.clone(),
        color,
        ..Default::default()
    };
    if kind == TokenKind::Comment && italic_comments {
        style.italics = true;
    }
    if kind == TokenKind::MissingVariable {
        style.underline = Stroke::new(1.0_f32, palette.missing);
    }
    style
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
    for span in spans {
        job.append(
            &text[span.range.clone()],
            0.0,
            token_format(&palette, font, span.kind, italic_comments),
        );
    }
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

pub fn plain_layout(text: &str, font: FontId, dark: bool) -> LayoutJob {
    LayoutJob::simple(
        text.into(),
        font,
        SyntaxPalette::new(dark).plain,
        f32::INFINITY,
    )
}

/// Color for a single token kind, for renderers that build their own [`LayoutJob`].
pub fn token_color(dark: bool, kind: TokenKind) -> Color32 {
    let palette = SyntaxPalette::new(dark);
    match kind {
        TokenKind::Plain => palette.plain,
        TokenKind::Comment => palette.comment,
        TokenKind::Separator => palette.separator,
        TokenKind::Method => palette.method,
        TokenKind::Url => palette.url,
        TokenKind::Header => palette.header,
        TokenKind::Variable => palette.variable,
        TokenKind::MissingVariable => palette.missing,
        TokenKind::String => palette.string,
        TokenKind::Number => palette.number,
    }
}

pub fn env_layout_with_spans(
    text: &str,
    font: FontId,
    dark: bool,
    known: Option<&BTreeSet<String>>,
) -> (LayoutJob, Vec<Span>) {
    let spans = env_spans(text, known);
    let job = spans_to_layout(text, &spans, &font, dark, false);
    (job, spans)
}

pub fn js_layout_with_spans(text: &str, font: FontId, dark: bool) -> (LayoutJob, Vec<Span>) {
    let spans = js_spans(text);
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
        keyword: palette.method,
        plain: palette.plain,
    }
}

pub fn body_layout_with_spans(
    text: &str,
    font: FontId,
    dark: bool,
    json_content_type: Option<bool>,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) -> (LayoutJob, Vec<Span>) {
    let spans = body_spans_with_responses(text, json_content_type, known, responses);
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
        env_layout_with_spans(text, font, dark, known).0
    }

    fn json_layout(text: &str, font: FontId, dark: bool) -> LayoutJob {
        let spans = posterman_core::highlight::json_spans(text);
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
        assert_eq!(missing.color, palette.missing);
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
