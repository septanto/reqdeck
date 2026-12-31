mod http;
mod js;
mod json;
mod markup;
mod yaml;

pub use http::{
    body_spans_with_multipart, env_spans, http_spans_with_responses, variable_spans_with_responses,
};
#[cfg(test)]
pub(crate) use js::is_js_reqdeck_global;
pub use js::js_spans;
pub(crate) use js::{
    expression_follows_word, is_js_ident_continue, is_js_ident_start, is_neutral_template_slash,
    js_lex_strict, possible_js_regex_end,
};
pub use json::json_spans;
pub use markup::markup_spans;
pub use yaml::yaml_spans;

use std::{
    collections::BTreeSet,
    ops::Range,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug)]
pub struct ResponseHighlightContext<'a> {
    pub current_file: &'a Path,
    pub cached_responses: &'a BTreeSet<(PathBuf, String)>,
}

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
    /// Numbers, and the JSON literals `true`, `false` and `null`.
    Number,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub range: Range<usize>,
    pub kind: TokenKind,
}

pub(super) fn push_span(spans: &mut Vec<Span>, start: usize, end: usize, kind: TokenKind) {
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

pub(super) fn split_leading_bom<'a>(spans: &mut Vec<Span>, text: &'a str) -> (usize, &'a str) {
    let (bom_len, rest) = crate::split_utf8_bom(text);
    if bom_len > 0 {
        push_span(spans, 0, bom_len, TokenKind::Plain);
    }
    (bom_len, rest)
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

/// Binary-search sorted, non-overlapping `spans` for the span covering `byte`, returning
/// `(span_index, span)` if found.
pub fn span_at_byte(spans: &[Span], byte: usize) -> Option<(usize, &Span)> {
    let idx = spans.partition_point(|s| s.range.end <= byte);
    let span = spans.get(idx)?;
    if span.range.start <= byte && byte < span.range.end {
        Some((idx, span))
    } else {
        None
    }
}

/// Syntax spans for a code document, chosen from the detected response format.
pub fn spans_for_format(format: crate::response_format::ResponseFormat, text: &str) -> Vec<Span> {
    use crate::response_format::ResponseFormat;
    match format {
        ResponseFormat::Json => json_spans(text),
        ResponseFormat::Xml | ResponseFormat::Html => markup_spans(text),
        ResponseFormat::Yaml => yaml_spans(text),
        _ => plain_spans(text),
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
        let spans = http_spans_with_responses(text, Some(&known), None);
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
            TokenKind::Number
        );
        assert_eq!(
            kind_at(&spans, text.find("null").unwrap()),
            TokenKind::Number
        );
    }

    #[test]
    fn unresolved_placeholders_are_classified_as_missing() {
        let text =
            "GET {{ name }}/{{missing}}/{{$randomInt}}\nGET {{open\nnext\n  ?id={{missing}}\n";
        let known = BTreeSet::from(["name".into()]);
        let spans = http_spans_with_responses(text, Some(&known), None);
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
    fn highlights_explicit_process_env_placeholders_in_http_and_env() {
        let text = "GET https://example.test/{{$env.CARGO_PKG_NAME}}/{{$env.REQDECK_UNSET_TEST_VAR_XYZ}}/{{$env.}}/{{$env}}\n";
        let known = BTreeSet::new();
        let spans = http_spans_with_responses(text, Some(&known), None);
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find("{{$env.CARGO_PKG_NAME}}").unwrap()),
            TokenKind::Variable
        );
        for needle in [
            "{{$env.REQDECK_UNSET_TEST_VAR_XYZ}}",
            "{{$env.}}",
            "{{$env}}",
        ] {
            assert_eq!(
                kind_at(&spans, text.find(needle).unwrap()),
                TokenKind::MissingVariable,
                "{needle}"
            );
        }

        let env_text = "token={{$env.CARGO_PKG_NAME}}\nbad={{$env.REQDECK_UNSET_TEST_VAR_XYZ}}\n";
        let env_sp = env_spans(env_text, Some(&known));
        assert_full_coverage(env_text, &env_sp);
        assert_eq!(
            kind_at(&env_sp, env_text.find("{{$env.CARGO_PKG_NAME}}").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(
                &env_sp,
                env_text
                    .find("{{$env.REQDECK_UNSET_TEST_VAR_XYZ}}")
                    .unwrap()
            ),
            TokenKind::MissingVariable
        );
    }

    #[test]
    fn http_json_body_highlights_keys_strings_numbers_keywords_and_variables() {
        let text = "### Create user\nPOST {{base}}/users\nContent-Type: application/json; charset=utf-8\n\n{\n  \"name\": \"{{name}}\",\n  \"id\": {{user1}},\n  \"missing\": \"{{unknown}}\",\n  \"score\": -42.5,\n  \"active\": true,\n  \"deleted\": null\n}\n### Plain body\nPOST {{base}}/raw\nContent-Type: text/plain\n\nnot_json = 123\n### Inferred JSON body\nPOST {{base}}/auto\n\n[{\"ok\": false}]\n";
        let known = BTreeSet::from(["base".into(), "name".into(), "user1".into()]);
        let spans = http_spans_with_responses(text, Some(&known), None);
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
            TokenKind::Number
        );
        assert_eq!(
            kind_at(&spans, text.find("null").unwrap()),
            TokenKind::Number
        );
        assert_eq!(kind_at(&spans, text.find("123").unwrap()), TokenKind::Plain);
        assert_eq!(
            kind_at(&spans, text.find("\"ok\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("false").unwrap()),
            TokenKind::Number
        );
    }

    #[test]
    fn json_body_detection_handles_templates_and_plus_json_content_types() {
        let text = concat!(
            "### Leading variable is not inferred as JSON\n",
            "POST {{base}}/raw\n\n",
            "{{payload}}\n",
            "status=false\n",
            "count=42\n",
            "### Partial template content type falls back to sniffing\n",
            "POST {{base}}/partial\n",
            "Content-Type: application/{{subtype}}\n\n",
            "{\"ok\": true}\n",
            "### Override with template content type falls back to sniffing\n",
            "POST {{base}}/override\n",
            "Content-Type: text/plain\n",
            "Content-Type: {{ct}}\n\n",
            "{\"reverted\": null}\n",
            "### Structured +json suffix (case-insensitive)\n",
            "POST {{base}}/problem\n",
            "Content-Type: application/problem+JSON; charset=utf-8\n\n",
            "\"detail\": 123\n",
            "### Bare +json without type/ is not JSON\n",
            "POST {{base}}/invalid-ct\n",
            "Content-Type: +json\n\n",
            "plain_num = 999\n",
        );
        let known = BTreeSet::from([
            "base".into(),
            "payload".into(),
            "subtype".into(),
            "ct".into(),
        ]);
        let spans = http_spans_with_responses(text, Some(&known), None);
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find("{{payload}}").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("false").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(kind_at(&spans, text.find("42").unwrap()), TokenKind::Plain);
        assert_eq!(
            kind_at(&spans, text.find("\"ok\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("true").unwrap()),
            TokenKind::Number
        );
        assert_eq!(
            kind_at(&spans, text.find("\"reverted\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("null").unwrap()),
            TokenKind::Number
        );
        assert_eq!(
            kind_at(&spans, text.find("\"detail\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("123").unwrap()),
            TokenKind::Number
        );
        assert_eq!(kind_at(&spans, text.find("999").unwrap()), TokenKind::Plain);
    }

    #[test]
    fn json_keywords_and_numbers_respect_word_boundaries() {
        let text = "untrue true_false my_null true_flag foo123 foo-1 123abc 2026-11-30 1.2.3 世界 cafétrue true世界 世界123 123é";
        let spans = json_spans(text);
        assert_full_coverage(text, &spans);
        assert_eq!(
            spans,
            vec![Span {
                range: 0..text.len(),
                kind: TokenKind::Plain,
            }]
        );

        let valid = r#"{"a":[0,-42.5,1.2e+10,2.5e-3,true,false,null]}"#;
        let valid_spans = json_spans(valid);
        assert_full_coverage(valid, &valid_spans);
        for num in ["0", "-42.5", "1.2e+10", "2.5e-3"] {
            assert_eq!(
                kind_at(&valid_spans, valid.find(num).unwrap()),
                TokenKind::Number,
                "{num}"
            );
        }
        for kw in ["true", "false", "null"] {
            assert_eq!(
                kind_at(&valid_spans, valid.find(kw).unwrap()),
                TokenKind::Number,
                "{kw}"
            );
        }
    }

    #[test]
    fn spans_cover_full_source_text() {
        let http = "GET {{base}}/users\n  ?id={{id}}\n";
        let env = "KEY=value\n# comment\n";
        let json = r#"{"a":1,"b":"x"}"#;
        assert_full_coverage(http, &http_spans_with_responses(http, None, None));
        assert_full_coverage(env, &env_spans(env, None));
        assert_full_coverage(json, &json_spans(json));
        assert_full_coverage("plain", &plain_spans("plain"));
        assert!(plain_spans("").is_empty());

        let js = "// @timeout 1500\n/* block */\nbeforeEach((req) => {\n  const n = 42;\n  log(`café ${n}`);\n});\nafterEach((res) => {});\nonError((err) => {});\nrequest(\"login\", { after(res) {} });\n";
        let js_out = js_spans(js);
        assert_full_coverage(js, &js_out);
        assert_eq!(kind_at(&js_out, js.find("//").unwrap()), TokenKind::Comment);
        assert_eq!(kind_at(&js_out, js.find("/*").unwrap()), TokenKind::Comment);
        for global in ["beforeEach", "afterEach", "onError", "request", "log"] {
            assert_eq!(
                kind_at(&js_out, js.find(global).unwrap()),
                TokenKind::Variable,
                "expected {global} to highlight as built-in global"
            );
        }
        assert_eq!(
            kind_at(&js_out, js.find("const").unwrap()),
            TokenKind::Method
        );
        assert_eq!(kind_at(&js_out, js.find("42").unwrap()), TokenKind::Number);
        assert_eq!(
            kind_at(&js_out, js.find("`café").unwrap()),
            TokenKind::String
        );
    }

    #[test]
    fn highlights_name_directives_and_cached_vs_uncached_response_refs() {
        let text = concat!(
            "@token = {{auth/login.http#getToken.response.body.access_token}}\n",
            "@same = {{localReq.response.body.$.id}}\n",
            "@broken = {{getToken.response.unknown}}\n",
            "### Get token\n",
            "# @name getToken\n",
            "# @name bad name\n",
            "# @namespace keep-as-comment\n",
            "GET https://example.test/users\n",
            "Authorization: Bearer {{token}}\n",
        );
        let known = BTreeSet::from(["token".into(), "same".into(), "broken".into()]);
        let cached = BTreeSet::from([(PathBuf::from("auth/login.http"), "getToken".into())]);
        let ctx = ResponseHighlightContext {
            current_file: Path::new("users.http"),
            cached_responses: &cached,
        };
        let spans = http_spans_with_responses(text, Some(&known), Some(ctx));
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(
                &spans,
                text.find("{{auth/login.http#getToken.response.body.access_token}}")
                    .unwrap()
            ),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(
                &spans,
                text.find("{{localReq.response.body.$.id}}").unwrap()
            ),
            TokenKind::MissingVariable
        );
        assert_eq!(
            kind_at(&spans, text.find("{{getToken.response.unknown}}").unwrap()),
            TokenKind::MissingVariable
        );
        assert_eq!(
            kind_at(&spans, text.find("@name getToken").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("getToken\n").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("bad name").unwrap()),
            TokenKind::MissingVariable
        );
        assert_eq!(
            kind_at(&spans, text.find("@namespace").unwrap()),
            TokenKind::Comment
        );
    }

    #[test]
    fn standalone_body_and_variable_spans_cover_utf8_and_highlight_json_and_vars() {
        let known = BTreeSet::from(["baseUrl".into(), "name".into()]);
        let cached = BTreeSet::from([(PathBuf::from("auth/login.http"), "login".into())]);
        let ctx = ResponseHighlightContext {
            current_file: Path::new("users.http"),
            cached_responses: &cached,
        };

        let url = "{{baseUrl}}/users/{{missing}}?token={{auth/login.http#login.response.body.tok}}";
        let url_spans = variable_spans_with_responses(url, TokenKind::Url, Some(&known), Some(ctx));
        assert_full_coverage(url, &url_spans);
        assert_eq!(
            kind_at(&url_spans, url.find("{{baseUrl}}").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&url_spans, url.find("/users/").unwrap()),
            TokenKind::Url
        );
        assert_eq!(
            kind_at(&url_spans, url.find("{{missing}}").unwrap()),
            TokenKind::MissingVariable
        );
        assert_eq!(
            kind_at(&url_spans, url.find("{{auth/login.http").unwrap()),
            TokenKind::Variable
        );

        let body = "{\n  \"name\": \"{{name}}\",\n  \"count\": 42,\n  \"ok\": true,\n  \"bad\": \"{{nope}}\"\n}";
        let headers = vec![(
            "Content-Type".into(),
            "application/json; charset=utf-8".into(),
        )];
        assert_eq!(
            crate::response_format::headers_json_content_type(&headers),
            Some(true)
        );
        let body_spans = body_spans_with_multipart(
            body,
            crate::response_format::headers_json_content_type(&headers),
            None,
            Some(&known),
            Some(ctx),
        );
        assert_full_coverage(body, &body_spans);
        assert_eq!(
            kind_at(&body_spans, body.find("\"name\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&body_spans, body.find("{{name}}").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&body_spans, body.find("42").unwrap()),
            TokenKind::Number
        );
        assert_eq!(
            kind_at(&body_spans, body.find("true").unwrap()),
            TokenKind::Number
        );
        assert_eq!(
            kind_at(&body_spans, body.find("{{nope}}").unwrap()),
            TokenKind::MissingVariable
        );

        // Plain body does not highlight JSON numbers/keywords.
        let plain = "count=42 true {{name}}";
        let plain_body =
            body_spans_with_multipart(plain, Some(false), None, Some(&known), Some(ctx));
        assert_full_coverage(plain, &plain_body);
        assert_eq!(
            kind_at(&plain_body, plain.find("42").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(
            kind_at(&plain_body, plain.find("true").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(
            kind_at(&plain_body, plain.find("{{name}}").unwrap()),
            TokenKind::Variable
        );
    }

    #[test]
    fn highlights_bare_url_empty_name_directive_multiline_json_key_and_bom() {
        let known = BTreeSet::from(["id".into()]);

        // Bare URL with HTTP version highlights URL as Url and version as Plain (not Method/Url).
        let bare = "https://example.test/{{ id }} HTTP/1.1\n";
        let spans = http_spans_with_responses(bare, Some(&known), None);
        assert_full_coverage(bare, &spans);
        assert_eq!(kind_at(&spans, 0), TokenKind::Url);
        assert_eq!(
            kind_at(&spans, bare.find("{{ id }}").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, bare.find("HTTP/1.1").unwrap()),
            TokenKind::Plain
        );

        // Empty `# @name` directive emits a MissingVariable error span on `@name`.
        let empty_name = "### Empty name\n# @name   \nGET https://example.test\n";
        let spans = http_spans_with_responses(empty_name, None, None);
        assert_full_coverage(empty_name, &spans);
        assert_eq!(
            kind_at(&spans, empty_name.find("@name").unwrap()),
            TokenKind::MissingVariable
        );

        // Multiline JSON key (`"key"\n  : value`) is highlighted as Header in both HTTP and body spans.
        let multiline_http = "POST https://example.test\nContent-Type: application/json\n\n{\n  \"key\"\n  : \"val\"\n}\n### Next\nGET https://example.test\n";
        let spans = http_spans_with_responses(multiline_http, None, None);
        assert_full_coverage(multiline_http, &spans);
        assert_eq!(
            kind_at(&spans, multiline_http.find("\"key\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, multiline_http.find("\"val\"").unwrap()),
            TokenKind::String
        );
        assert_eq!(
            kind_at(&spans, multiline_http.find("### Next").unwrap()),
            TokenKind::Separator
        );

        let multiline_body = "{\n  \"key\"\n  : 42\n}";
        let body_spans = body_spans_with_multipart(multiline_body, None, None, None, None);
        assert_full_coverage(multiline_body, &body_spans);
        assert_eq!(
            kind_at(&body_spans, multiline_body.find("\"key\"").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&body_spans, multiline_body.find("42").unwrap()),
            TokenKind::Number
        );

        // Leading UTF-8 BOM preserves full byte coverage and does not break line-0 tokens.
        let bom_http = "\u{feff}### First\nGET https://example.test\n";
        let bom_spans = http_spans_with_responses(bom_http, None, None);
        assert_full_coverage(bom_http, &bom_spans);
        assert_eq!(
            kind_at(&bom_spans, bom_http.find("### First").unwrap()),
            TokenKind::Separator
        );

        let bom_env = "\u{feff}# comment\nKEY=value\n";
        let env_sp = env_spans(bom_env, None);
        assert_full_coverage(bom_env, &env_sp);
        assert_eq!(
            kind_at(&env_sp, bom_env.find("# comment").unwrap()),
            TokenKind::Comment
        );
        assert_eq!(
            kind_at(&env_sp, bom_env.find("KEY=").unwrap()),
            TokenKind::Header
        );

        let bom_json = "\u{feff}{\"a\":1}";
        let json_sp = json_spans(bom_json);
        assert_full_coverage(bom_json, &json_sp);
        assert_eq!(
            kind_at(&json_sp, bom_json.find("\"a\"").unwrap()),
            TokenKind::Header
        );
    }

    #[test]
    fn markup_highlights_tags_attributes_comments_cdata_and_entities() {
        let text = concat!(
            "<?xml version=\"1.0\"?>\n",
            "<!-- note -->\n",
            "<root xmlns:x=\"urn:x\" count='2'>\n",
            "  <![CDATA[<raw> & text]]>\n",
            "  <x:child a=\"1\"/>text &amp; more &#65;\n",
            "</root>\n",
        );
        let spans = markup_spans(text);
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find("<!--").unwrap()),
            TokenKind::Comment
        );
        assert_eq!(
            kind_at(&spans, text.find("<?xml").unwrap()),
            TokenKind::Separator
        );
        assert_eq!(
            kind_at(&spans, text.find("<![CDATA[").unwrap()),
            TokenKind::Separator
        );
        assert_eq!(
            kind_at(&spans, text.find("<raw>").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(
            kind_at(&spans, text.find("root").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&spans, text.find("x:child").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&spans, text.find("xmlns:x").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("\"urn:x\"").unwrap()),
            TokenKind::String
        );
        assert_eq!(
            kind_at(&spans, text.find("'2'").unwrap()),
            TokenKind::String
        );
        assert_eq!(
            kind_at(&spans, text.find("&amp;").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("&#65;").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("count").unwrap()),
            TokenKind::Header
        );

        let html = "<!DOCTYPE html>\n<html lang=\"en\"><body>hi<br></body></html>\n";
        let html_spans = markup_spans(html);
        assert_full_coverage(html, &html_spans);
        assert_eq!(kind_at(&html_spans, 0), TokenKind::Separator);
        assert_eq!(
            kind_at(&html_spans, html.find("lang").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&html_spans, html.find("br").unwrap()),
            TokenKind::Method
        );
    }

    #[test]
    fn markup_highlighting_is_utf8_safe_for_unterminated_constructs() {
        for text in [
            "<a title=\"café 世界\">é</a>",
            "<!-- unterminated 世界",
            "<![CDATA[ unterminated 世界",
            "<!DOCTYPE x [ 世界",
            "<unterminated attr=\"世界\"",
            "text & 世界 &amp",
            "<<>>&;",
            "",
        ] {
            let spans = markup_spans(text);
            assert_full_coverage(text, &spans);
        }
    }

    #[test]
    fn yaml_highlights_keys_scalars_comments_anchors_and_block_scalars() {
        let text = concat!(
            "---\n",
            "# top comment\n",
            "name: \"Ada 世界\"\n",
            "count: 42\n",
            "ratio: -1.5e+3\n",
            "active: true\n",
            "missing: null\n",
            "list:\n",
            "  - one\n",
            "  - 2\n",
            "anchor: &base value\n",
            "alias: *base\n",
            "tagged: !!str 7\n",
            "script: |\n",
            "  line one: not a key\n",
            "  # still scalar\n",
            "url: https://example.test:8443/path\n",
            "empty:\n",
            "...\n",
        );
        let spans = yaml_spans(text);
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find("---").unwrap()),
            TokenKind::Separator
        );
        assert_eq!(
            kind_at(&spans, text.find("...").unwrap()),
            TokenKind::Separator
        );
        assert_eq!(
            kind_at(&spans, text.find("# top comment").unwrap()),
            TokenKind::Comment
        );
        assert_eq!(
            kind_at(&spans, text.find("name:").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("\"Ada 世界\"").unwrap()),
            TokenKind::String
        );
        assert_eq!(kind_at(&spans, text.find("42").unwrap()), TokenKind::Number);
        assert_eq!(
            kind_at(&spans, text.find("-1.5e+3").unwrap()),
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
            kind_at(&spans, text.find("&base").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("*base").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("!!str").unwrap()),
            TokenKind::Separator
        );
        // Block scalar content stays one string, including what looks like a key or comment.
        assert_eq!(
            kind_at(&spans, text.find("line one").unwrap()),
            TokenKind::String
        );
        assert_eq!(
            kind_at(&spans, text.find("# still scalar").unwrap()),
            TokenKind::String
        );
        // A colon inside a URL value does not turn it into a key.
        assert_eq!(
            kind_at(&spans, text.find("https://example.test").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(
            kind_at(&spans, text.find("url:").unwrap()),
            TokenKind::Header
        );
    }

    #[test]
    fn yaml_highlighting_is_utf8_safe_and_handles_odd_input() {
        for text in [
            "key: \"unterminated 世界",
            "- item 世界\n- 2\n",
            "flow: [1, \"two\", {a: b}]\n",
            "\u{feff}key: value\n",
            "just a scalar line 世界\n",
            "",
        ] {
            let spans = yaml_spans(text);
            assert_full_coverage(text, &spans);
        }
        let flow = "flow: [1, \"two\", {a: b}]";
        let spans = yaml_spans(flow);
        assert_eq!(
            kind_at(&spans, flow.find("flow").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, flow.find("\"two\"").unwrap()),
            TokenKind::String
        );
    }

    #[test]
    fn yaml_value_lexing_respects_word_boundaries_and_runs_in_linear_time() {
        let text = concat!(
            "flag: atrue\n",
            "date: 2026-01-01\n",
            "host: myhos123\n",
            "malformed: [1e, 1e+, 1e-, 1., .]\n",
            "valid: [0, -1.5e+3, .5, true, ~, null]\n",
        );
        let spans = yaml_spans(text);
        assert_full_coverage(text, &spans);

        // Embedded keywords and numeric substrings stay Plain.
        assert_eq!(
            kind_at(&spans, text.find("true\n").unwrap()),
            TokenKind::Plain
        );
        assert_eq!(kind_at(&spans, text.find("-01").unwrap()), TokenKind::Plain);
        assert_eq!(kind_at(&spans, text.find("123").unwrap()), TokenKind::Plain);
        for bad in ["1e,", "1e+,", "1e-,", "1.,", ".]"] {
            assert_eq!(
                kind_at(&spans, text.find(bad).unwrap()),
                TokenKind::Plain,
                "{bad} should not be highlighted as a number"
            );
        }

        // Valid numbers and keywords inside flow collections still highlight.
        assert_eq!(kind_at(&spans, text.find("0,").unwrap()), TokenKind::Number);
        assert_eq!(
            kind_at(&spans, text.find("-1.5e+3").unwrap()),
            TokenKind::Number
        );
        assert_eq!(kind_at(&spans, text.find(".5").unwrap()), TokenKind::Number);
        assert_eq!(
            kind_at(&spans, text.find("true,").unwrap()),
            TokenKind::Method
        );
        assert_eq!(kind_at(&spans, text.find('~').unwrap()), TokenKind::Method);
        assert_eq!(
            kind_at(&spans, text.find("null]").unwrap()),
            TokenKind::Method
        );

        // Long non-matching numeric and alpha scalars lex linearly (previously O(N^2)).
        let long_digits = format!("digits: {}x\n", "0".repeat(100_000));
        let long_alpha = format!("token: {}\n", "a".repeat(100_000));
        for large in [&long_digits, &long_alpha] {
            let spans = yaml_spans(large);
            assert_full_coverage(large, &spans);
            assert_eq!(
                kind_at(&spans, large.find(": ").unwrap() + 2),
                TokenKind::Plain
            );
        }
    }

    #[test]
    fn highlights_multipart_boundaries_part_headers_and_file_directives() {
        let known: BTreeSet<String> = ["avatar".into()].into_iter().collect();
        let text = concat!(
            "### Upload\n",
            "POST https://api.test/upload\n",
            "Content-Type: multipart/form-data; boundary=B1\n",
            "\n",
            "--B1\n",
            "Content-Disposition: form-data; name=\"file\"\n",
            "\n",
            "< ./{{avatar}}.png\n",
            "--B1--\n",
            "### Binary\n",
            "POST https://api.test/bin\n",
            "\n",
            "<@ ./tpl.json\n",
        );
        let spans = http_spans_with_responses(text, Some(&known), None);
        assert_full_coverage(text, &spans);
        assert_eq!(
            kind_at(&spans, text.find("--B1\n").unwrap()),
            TokenKind::Separator
        );
        assert_eq!(
            kind_at(&spans, text.find("Content-Disposition:").unwrap()),
            TokenKind::Header
        );
        assert_eq!(
            kind_at(&spans, text.find("< ./").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&spans, text.find("./{{avatar}}").unwrap()),
            TokenKind::Url
        );
        assert_eq!(
            kind_at(&spans, text.find("{{avatar}}").unwrap()),
            TokenKind::Variable
        );
        assert_eq!(
            kind_at(&spans, text.find("--B1--\n").unwrap()),
            TokenKind::Separator
        );
        assert_eq!(
            kind_at(&spans, text.find("<@ ./tpl.json").unwrap()),
            TokenKind::Method
        );
        assert_eq!(
            kind_at(&spans, text.find("./tpl.json").unwrap()),
            TokenKind::Url
        );

        // A `<@` line inside a multipart part with no blank line stays in the header section
        // and must NOT be highlighted as a file directive.
        let malformed = concat!(
            "POST https://api.test/upload\n",
            "Content-Type: multipart/form-data; boundary=B1\n",
            "\n",
            "--B1\n",
            "Content-Disposition: form-data; name=\"meta\"\n",
            "<@ ./no_blank.json\n",
            "--B1--\n",
        );
        let malformed_spans = http_spans_with_responses(malformed, None, None);
        assert_full_coverage(malformed, &malformed_spans);
        assert_eq!(
            kind_at(
                &malformed_spans,
                malformed.find("<@ ./no_blank.json").unwrap()
            ),
            TokenKind::Plain
        );
        assert_eq!(
            kind_at(&malformed_spans, malformed.find("./no_blank.json").unwrap()),
            TokenKind::Plain
        );
    }

    #[test]
    fn span_at_byte_handles_boundaries_gaps_empty_and_zero_length_spans() {
        assert!(span_at_byte(&[], 0).is_none());
        let spans = [
            Span {
                range: 0..3,
                kind: TokenKind::Method,
            },
            Span {
                range: 3..3,
                kind: TokenKind::Plain,
            },
            Span {
                range: 3..6,
                kind: TokenKind::Url,
            },
            Span {
                range: 8..10,
                kind: TokenKind::Header,
            },
        ];
        assert_eq!(
            span_at_byte(&spans, 0).map(|(i, s)| (i, s.kind)),
            Some((0, TokenKind::Method))
        );
        assert_eq!(
            span_at_byte(&spans, 2).map(|(i, s)| (i, s.kind)),
            Some((0, TokenKind::Method))
        );
        // Exclusive end advances past the zero-length span to the adjacent span.
        assert_eq!(
            span_at_byte(&spans, 3).map(|(i, s)| (i, s.kind)),
            Some((2, TokenKind::Url))
        );
        assert!(span_at_byte(&spans, 6).is_none());
        assert!(span_at_byte(&spans, 7).is_none());
        assert_eq!(
            span_at_byte(&spans, 8).map(|(i, s)| (i, s.kind)),
            Some((3, TokenKind::Header))
        );
        assert!(span_at_byte(&spans, 10).is_none());
        assert!(span_at_byte(&spans, usize::MAX).is_none());
    }

    #[test]
    fn spans_for_format_picks_a_lexer_from_the_response_format() {
        use crate::response_format::ResponseFormat;
        let json = spans_for_format(ResponseFormat::Json, "{\"ok\":true}");
        assert!(json.iter().any(|span| span.kind == TokenKind::Header));
        let markup = spans_for_format(ResponseFormat::Xml, "<a b=\"1\"/>");
        assert!(markup.iter().any(|span| span.kind == TokenKind::Method));
        let yaml = spans_for_format(ResponseFormat::Yaml, "key: 1");
        assert!(yaml.iter().any(|span| span.kind == TokenKind::Header));
        let plain = spans_for_format(ResponseFormat::Csv, "a,b");
        assert!(plain.iter().all(|span| span.kind == TokenKind::Plain));
    }
}
