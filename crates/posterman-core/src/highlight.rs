use std::{collections::BTreeSet, ops::Range};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Plain,
    Comment,
    Separator,
    Method,
    Url,
    Header,
    Variable,
    MissingVariable,
    String,
    Number,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub range: Range<usize>,
    pub kind: TokenKind,
}

fn push_span(spans: &mut Vec<Span>, start: usize, end: usize, kind: TokenKind) {
    if start < end {
        if let Some(last) = spans.last_mut()
            && last.kind == kind
            && last.range.end == start
        {
            last.range.end = end;
            return;
        }
        spans.push(Span {
            range: start..end,
            kind,
        });
    }
}

fn push_variables(
    spans: &mut Vec<Span>,
    mut offset: usize,
    mut text: &str,
    base_kind: TokenKind,
    known: Option<&BTreeSet<String>>,
) {
    while let Some(start) = text.find("{{") {
        push_span(spans, offset, offset + start, base_kind);
        let after = &text[start + 2..];
        let Some(close) = after.find("}}") else {
            // Unclosed placeholders are marked missing through the end of this slice.
            // Callers pass one line at a time.
            push_span(
                spans,
                offset + start,
                offset + text.len(),
                TokenKind::MissingVariable,
            );
            return;
        };
        let token_end = start + 2 + close + 2;
        let kind = placeholder_kind(known, after[..close].trim());
        push_span(spans, offset + start, offset + token_end, kind);
        offset += token_end;
        text = &text[token_end..];
    }
    push_span(spans, offset, offset + text.len(), base_kind);
}

fn placeholder_kind(known: Option<&BTreeSet<String>>, name: &str) -> TokenKind {
    let unresolved =
        !crate::env::is_valid_name(name) || known.is_some_and(|known| !known.contains(name));
    if unresolved {
        TokenKind::MissingVariable
    } else {
        TokenKind::Variable
    }
}

fn push_assignment(
    spans: &mut Vec<Span>,
    offset: usize,
    line: &str,
    known: Option<&BTreeSet<String>>,
) {
    if let Some(equals) = line.find('=') {
        push_span(spans, offset, offset + equals + 1, TokenKind::Header);
        push_variables(
            spans,
            offset + equals + 1,
            &line[equals + 1..],
            TokenKind::String,
            known,
        );
    } else {
        push_span(spans, offset, offset + line.len(), TokenKind::Plain);
    }
}

fn is_json_content_type(value: &str) -> Option<bool> {
    let media_type = value.split(';').next().unwrap_or(value).trim();
    if media_type.is_empty() || media_type.starts_with("{{") {
        None
    } else if media_type.eq_ignore_ascii_case("application/json")
        || media_type.to_ascii_lowercase().ends_with("+json")
    {
        Some(true)
    } else {
        Some(false)
    }
}

pub fn http_spans(text: &str, known: Option<&BTreeSet<String>>) -> Vec<Span> {
    enum State {
        Preamble,
        Headers { json_content_type: Option<bool> },
        Body { is_json: Option<bool> },
    }
    let mut spans = Vec::new();
    let mut state = State::Preamble;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("###") {
            state = State::Preamble;
            push_span(
                &mut spans,
                offset,
                offset + line.len(),
                TokenKind::Separator,
            );
        } else if !matches!(state, State::Body { .. })
            && (trimmed.starts_with('#') || trimmed.starts_with("//"))
        {
            push_span(&mut spans, offset, offset + line.len(), TokenKind::Comment);
        } else {
            match &mut state {
                State::Preamble if trimmed.starts_with('@') => {
                    push_assignment(&mut spans, offset, line, known)
                }
                State::Preamble if !trimmed.trim().is_empty() => {
                    let leading = line.len() - trimmed.len();
                    let end = leading + trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
                    push_span(&mut spans, offset, offset + leading, TokenKind::Plain);
                    push_variables(
                        &mut spans,
                        offset + leading,
                        &line[leading..end],
                        TokenKind::Method,
                        known,
                    );
                    push_variables(
                        &mut spans,
                        offset + end,
                        &line[end..],
                        TokenKind::Url,
                        known,
                    );
                    state = State::Headers {
                        json_content_type: None,
                    };
                }
                State::Headers { json_content_type } if trimmed.trim().is_empty() => {
                    let is_json = *json_content_type;
                    push_span(&mut spans, offset, offset + line.len(), TokenKind::Plain);
                    state = State::Body { is_json };
                }
                State::Headers { .. } if trimmed.trim().starts_with(['?', '&']) => {
                    push_variables(&mut spans, offset, line, TokenKind::Url, known);
                }
                State::Headers { json_content_type } => {
                    if let Some(colon) = line.find(':') {
                        if line[..colon].trim().eq_ignore_ascii_case("content-type")
                            && let Some(is_json) = is_json_content_type(&line[colon + 1..])
                        {
                            *json_content_type = Some(is_json);
                        }
                        push_variables(
                            &mut spans,
                            offset,
                            &line[..colon + 1],
                            TokenKind::Header,
                            known,
                        );
                        push_variables(
                            &mut spans,
                            offset + colon + 1,
                            &line[colon + 1..],
                            TokenKind::Plain,
                            known,
                        );
                    } else {
                        push_variables(&mut spans, offset, line, TokenKind::Plain, known);
                    }
                }
                State::Body { is_json } => {
                    if is_json.is_none() && !trimmed.trim().is_empty() {
                        *is_json = Some(trimmed.starts_with(['{', '[']));
                    }
                    if *is_json == Some(true) {
                        push_json(&mut spans, offset, line, known, true);
                    } else {
                        push_variables(&mut spans, offset, line, TokenKind::Plain, known);
                    }
                }
                State::Preamble => push_variables(&mut spans, offset, line, TokenKind::Plain, known),
            }
        }
        offset += line.len();
    }
    spans
}

pub fn plain_spans(text: &str) -> Vec<Span> {
    if text.is_empty() {
        Vec::new()
    } else {
        vec![Span {
            range: 0..text.len(),
            kind: TokenKind::Plain,
        }]
    }
}

pub fn env_spans(text: &str, known: Option<&BTreeSet<String>>) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with('#') || line.trim_start().starts_with("//") {
            push_span(&mut spans, offset, offset + line.len(), TokenKind::Comment);
        } else {
            push_assignment(&mut spans, offset, line, known);
        }
        offset += line.len();
    }
    spans
}

/// A small JSON lexer for request and response display; formatting/validity is
/// handled by serde_json. Byte ranges always follow UTF-8 boundaries, including escapes.
pub fn json_spans(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    push_json(&mut spans, 0, text, None, false);
    spans
}

fn push_json(
    spans: &mut Vec<Span>,
    offset: usize,
    text: &str,
    known: Option<&BTreeSet<String>>,
    allow_variables: bool,
) {
    let mut pos = 0;
    while pos < text.len() {
        let rest = &text[pos..];
        if allow_variables && rest.starts_with("{{") {
            let after = &rest[2..];
            let Some(close) = after.find("}}") else {
                push_span(
                    spans,
                    offset + pos,
                    offset + text.len(),
                    TokenKind::MissingVariable,
                );
                return;
            };
            let length = 2 + close + 2;
            let kind = placeholder_kind(known, after[..close].trim());
            push_span(spans, offset + pos, offset + pos + length, kind);
            pos += length;
            continue;
        }
        let ch = rest.chars().next().unwrap();
        let mut length = ch.len_utf8();
        let mut kind = TokenKind::Plain;
        if ch == '"' {
            let mut escaped = false;
            for (index, ch) in rest.char_indices().skip(1) {
                length = index + ch.len_utf8();
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    break;
                }
            }
            kind = if rest[length..].trim_start().starts_with(':') {
                TokenKind::Header
            } else {
                TokenKind::String
            };
            if allow_variables {
                push_variables(spans, offset + pos, &rest[..length], kind, known);
                pos += length;
                continue;
            }
        } else if ch.is_ascii_digit()
            || (ch == '-' && rest[1..].starts_with(|c: char| c.is_ascii_digit()))
        {
            length = rest
                .find(|ch: char| !ch.is_ascii_digit() && !matches!(ch, '-' | '+' | '.' | 'e' | 'E'))
                .unwrap_or(rest.len());
            kind = TokenKind::Number;
        } else if let Some(keyword) = ["true", "false", "null"].into_iter().find(|word| {
            rest.starts_with(word)
                && !rest[word.len()..]
                    .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        }) {
            length = keyword.len();
            kind = TokenKind::Method;
        } else {
            length = rest
                .char_indices()
                .skip(1)
                .find(|(_, ch)| {
                    *ch == '"'
                        || ch.is_ascii_digit()
                        || matches!(ch, '-' | 't' | 'f' | 'n')
                        || (allow_variables && *ch == '{')
                })
                .map(|(index, _)| index)
                .unwrap_or(rest.len());
        }
        push_span(spans, offset + pos, offset + pos + length, kind);
        pos += length;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_full_coverage(text: &str, spans: &[Span]) {
        let mut end = 0;
        for span in spans {
            assert_eq!(span.range.start, end);
            assert!(span.range.start < span.range.end);
            assert!(text.is_char_boundary(span.range.start));
            assert!(text.is_char_boundary(span.range.end));
            end = span.range.end;
        }
        assert_eq!(end, text.len());
    }

    fn kind_at(spans: &[Span], offset: usize) -> TokenKind {
        spans
            .iter()
            .find(|span| span.range.contains(&offset))
            .unwrap()
            .kind
    }

    #[test]
    fn highlighting_preserves_utf8_and_only_colors_structural_comments() {
        let text = "@base = {{host}}\n# comment {{ignored}}\n### Unicode 世界\nGET {{base}}/é\nX-Header: {{token}}\n\n# body is literal\n// body also literal\n";
        let known = BTreeSet::from(["host".into()]);
        let spans = http_spans(text, Some(&known));
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find("# comment").unwrap()),
            TokenKind::Comment
        );
        assert_eq!(
            kind_at(&spans, text.find("# body").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(
            kind_at(&spans, text.find("{{host}}").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("{{token}}").unwrap()),
            TokenKind::MissingVariable
        );
    }

    #[test]
    fn json_highlighting_preserves_escaped_strings_numbers_and_unicode() {
        let text = r#"{"世界":"quote: \" emoji 🙂", "value":-1.2e+10,"flag":true,"empty":null}"#;
        let spans = json_spans(text);
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find("\"世界\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("\"quote").unwrap()),
            TokenKind::String
        );
        assert_eq!(
            kind_at(&spans, text.find("-1.2e+10").unwrap()),
            TokenKind::Number
        );
        assert_eq!(
            kind_at(&spans, text.find("true").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&spans, text.find("null").unwrap()),
            TokenKind::Method
        );
    }

    #[test]
    fn unresolved_placeholders_are_classified_as_missing() {
        let text =
            "GET {{ name }}/{{missing}}/{{$randomInt}}\nGET {{open\nnext\n  ?id={{missing}}\n";
        let known = BTreeSet::from(["name".into()]);
        let spans = http_spans(text, Some(&known));
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find("{{ name }}").unwrap()),
            TokenKind::Variable
        );
        for needle in ["{{missing}}", "{{$randomInt}}", "{{open"] {
            assert_eq!(
                kind_at(&spans, text.find(needle).unwrap()),
                TokenKind::MissingVariable,
                "{needle}"
            );
        }
        assert_ne!(
            kind_at(&spans, text.find("next").unwrap()),
            TokenKind::MissingVariable
        );
        assert_eq!(kind_at(&spans, text.find("?id=").unwrap()), TokenKind::Url);
    }

    #[test]
    fn http_json_body_highlights_keys_strings_numbers_keywords_and_variables() {
        let text = "### Create user\nPOST {{base}}/users\nContent-Type: application/json; charset=utf-8\n\n{\n  \"name\": \"{{name}}\",\n  \"id\": {{user1}},\n  \"missing\": \"{{unknown}}\",\n  \"score\": -42.5,\n  \"active\": true,\n  \"deleted\": null\n}\n### Plain body\nPOST {{base}}/raw\nContent-Type: text/plain\n\nnot_json = 123\n### Inferred JSON body\nPOST {{base}}/auto\n\n[{\"ok\": false}]\n";
        let known = BTreeSet::from(["base".into(), "name".into(), "user1".into()]);
        let spans = http_spans(text, Some(&known));
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find("\"name\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("\"{{name}}\"").unwrap()),
            TokenKind::String
        );
        assert_eq!(
            kind_at(&spans, text.find("{{name}}").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("{{user1}}").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("{{unknown}}").unwrap()),
            TokenKind::MissingVariable
        );
        assert_eq!(
            kind_at(&spans, text.find("-42.5").unwrap()),
            TokenKind::Number
        );
        assert_eq!(
            kind_at(&spans, text.find("true").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&spans, text.find("null").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&spans, text.find("123").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(
            kind_at(&spans, text.find("\"ok\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("false").unwrap()),
            TokenKind::Method
        );
    }

    #[test]
    fn spans_cover_full_source_text() {
        let http = "GET {{base}}/users\n  ?id={{id}}\n";
        let env = "KEY=value\n# comment\n";
        let json = r#"{"a":1,"b":"x"}"#;
        assert_full_coverage(http, &http_spans(http, None));
        assert_full_coverage(env, &env_spans(env, None));
        assert_full_coverage(json, &json_spans(json));
        assert_full_coverage("plain", &plain_spans("plain"));
        assert!(plain_spans("").is_empty());
    }
}
