use eframe::egui::{Color32, FontId, Stroke, TextFormat, text::LayoutJob};
use posterman_core::highlight::{
    ResponseHighlightContext, Span, TokenKind, body_spans_with_responses, env_spans,
    http_spans_with_responses, variable_spans_with_responses,
};
use std::collections::BTreeSet;

struct Palette {
    plain: Color32,
    comment: Color32,
    separator: Color32,
    method: Color32,
    url: Color32,
    header: Color32,
    variable: Color32,
    missing: Color32,
    string: Color32,
    number: Color32,
}

impl Palette {
    fn new(dark: bool) -> Self {
        if dark {
            Self {
                plain: Color32::from_rgb(215, 215, 220),
                comment: Color32::from_rgb(135, 150, 135),
                separator: Color32::from_rgb(235, 175, 95),
                method: Color32::from_rgb(100, 210, 165),
                url: Color32::from_rgb(120, 185, 245),
                header: Color32::from_rgb(190, 155, 240),
                variable: Color32::from_rgb(245, 205, 100),
                missing: Color32::from_rgb(244, 71, 71),
                string: Color32::from_rgb(155, 205, 145),
                number: Color32::from_rgb(235, 165, 115),
            }
        } else {
            Self {
                plain: Color32::from_rgb(35, 40, 45),
                comment: Color32::from_rgb(105, 115, 105),
                separator: Color32::from_rgb(145, 75, 15),
                method: Color32::from_rgb(15, 120, 75),
                url: Color32::from_rgb(25, 90, 165),
                header: Color32::from_rgb(110, 50, 155),
                variable: Color32::from_rgb(150, 100, 0),
                missing: Color32::from_rgb(205, 49, 49),
                string: Color32::from_rgb(60, 120, 40),
                number: Color32::from_rgb(160, 70, 30),
            }
        }
    }

    fn format(&self, font: &FontId, kind: TokenKind, italic_comments: bool) -> TextFormat {
        let color = match kind {
            TokenKind::Plain => self.plain,
            TokenKind::Comment => self.comment,
            TokenKind::Separator => self.separator,
            TokenKind::Method => self.method,
            TokenKind::Url => self.url,
            TokenKind::Header => self.header,
            TokenKind::Variable => self.variable,
            TokenKind::MissingVariable => self.missing,
            TokenKind::String => self.string,
            TokenKind::Number => self.number,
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
            style.underline = Stroke::new(1.0_f32, self.missing);
        }
        style
    }
}

fn spans_to_layout(
    text: &str,
    spans: &[Span],
    font: &FontId,
    dark: bool,
    italic_comments: bool,
) -> LayoutJob {
    let palette = Palette::new(dark);
    let mut job = LayoutJob::default();
    job.text.reserve(text.len());
    job.sections.reserve(spans.len());
    for span in spans {
        job.append(
            &text[span.range.clone()],
            0.0,
            palette.format(font, span.kind, italic_comments),
        );
    }
    job
}

pub fn http_layout(
    text: &str,
    font: FontId,
    dark: bool,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) -> LayoutJob {
    let spans = http_spans_with_responses(text, known, responses);
    spans_to_layout(text, &spans, &font, dark, true)
}

pub fn plain_layout(text: &str, font: FontId, dark: bool) -> LayoutJob {
    LayoutJob::simple(text.into(), font, Palette::new(dark).plain, f32::INFINITY)
}

pub fn env_layout(
    text: &str,
    font: FontId,
    dark: bool,
    known: Option<&BTreeSet<String>>,
) -> LayoutJob {
    let spans = env_spans(text, known);
    spans_to_layout(text, &spans, &font, dark, false)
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
    let palette = Palette::new(dark);
    JsonColors {
        key: palette.header,
        string: palette.string,
        number: palette.number,
        keyword: palette.method,
        plain: palette.plain,
    }
}

#[cfg(test)]
pub fn json_layout(text: &str, font: FontId, dark: bool) -> LayoutJob {
    let spans = posterman_core::highlight::json_spans(text);
    spans_to_layout(text, &spans, &font, dark, false)
}

pub fn body_layout(
    text: &str,
    font: FontId,
    dark: bool,
    json_content_type: Option<bool>,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) -> LayoutJob {
    let spans = body_spans_with_responses(text, json_content_type, known, responses);
    spans_to_layout(text, &spans, &font, dark, false)
}

pub fn variable_layout(
    text: &str,
    font: FontId,
    dark: bool,
    base_kind: TokenKind,
    known: Option<&BTreeSet<String>>,
    responses: Option<ResponseHighlightContext<'_>>,
) -> LayoutJob {
    let spans = variable_spans_with_responses(text, base_kind, known, responses);
    spans_to_layout(text, &spans, &font, dark, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_spans_to_colors_and_underlines_missing_variables() {
        let text = "# comment\nGET {{known}}/{{missing}}\n";
        let known = BTreeSet::from(["known".into()]);
        let job = http_layout(text, FontId::monospace(14.0), true, Some(&known), None);
        assert_eq!(job.text, text);
        let palette = Palette::new(true);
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
