use super::{Request, format_header_line, sanitize_single_line};

/// Formatting options for serializing a [`Request`] as a canonical `.http` block.
#[derive(Clone, Debug)]
pub struct HttpBlockFormat<'a> {
    pub title: Option<&'a str>,
    pub comments: &'a [String],
    pub request_id: Option<&'a str>,
    /// Active `?param=value` / `&param=value` continuation lines (without leading indentation).
    pub query_lines: &'a [String],
    /// Commented optional `?param=value` / `&param=value` lines (without leading `# `).
    pub commented_query_lines: &'a [String],
    /// Commented disabled headers emitted as `# Name: value` lines.
    pub commented_headers: &'a [(String, String)],
    pub eol: &'a str,
}

impl Default for HttpBlockFormat<'_> {
    fn default() -> Self {
        Self {
            title: None,
            comments: &[],
            request_id: None,
            query_lines: &[],
            commented_query_lines: &[],
            commented_headers: &[],
            eol: "\n",
        }
    }
}

impl Request {
    /// Serialize this request as a canonical `.http` block.
    pub fn format_http_block(&self, fmt: &HttpBlockFormat<'_>) -> String {
        let eol = if fmt.eol.is_empty() { "\n" } else { fmt.eol };
        let mut out = String::new();
        if let Some(title) = fmt.title {
            let clean = sanitize_single_line(title);
            let clean = clean.strip_prefix("###").map_or(clean.as_str(), str::trim);
            if clean.is_empty() {
                out.push_str("###");
            } else {
                out.push_str("### ");
                out.push_str(clean);
            }
            out.push_str(eol);
        }
        for comment in fmt.comments {
            let clean = sanitize_single_line(comment);
            if clean
                .strip_prefix("@name")
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
            {
                out.push_str("# - ");
            } else {
                out.push_str("# ");
            }
            out.push_str(&clean);
            out.push_str(eol);
        }
        if let Some(id) = fmt.request_id {
            out.push_str("# @name ");
            out.push_str(&sanitize_single_line(id));
            out.push_str(eol);
        }
        out.push_str(&sanitize_single_line(&self.method));
        out.push(' ');
        out.push_str(&sanitize_single_line(&self.url));
        if let Some(version) = &self.version {
            out.push(' ');
            out.push_str(&sanitize_single_line(version));
        }
        out.push_str(eol);
        for line in fmt.query_lines {
            out.push_str("  ");
            out.push_str(&sanitize_single_line(line));
            out.push_str(eol);
        }
        for line in fmt.commented_query_lines {
            out.push_str("  # ");
            out.push_str(&sanitize_single_line(line));
            out.push_str(eol);
        }
        for (name, value) in &self.headers {
            let clean_name = sanitize_single_line(name);
            let clean_val = sanitize_single_line(value);
            out.push_str(&format_header_line(&clean_name, &clean_val));
            out.push_str(eol);
        }
        for (name, value) in fmt.commented_headers {
            let clean_name = sanitize_single_line(name);
            let clean_val = sanitize_single_line(value);
            out.push_str("# ");
            out.push_str(&format_header_line(&clean_name, &clean_val));
            out.push_str(eol);
        }
        if let Some(body) = &self.body
            && !body.is_empty()
        {
            out.push_str(eol);
            out.push_str(body);
            if !body.ends_with('\n') {
                out.push_str(eol);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_document;

    #[test]
    fn format_http_block_normalizes_empty_body_and_guards_at_name_comments() {
        let req = Request {
            method: "GET".into(),
            url: "https://example.com".into(),
            version: None,
            headers: vec![("Accept".into(), "application/json".into())],
            body: Some(String::new()),
        };
        let rendered = req.format_http_block(&HttpBlockFormat {
            comments: &["@name not a directive".to_owned()],
            ..HttpBlockFormat::default()
        });
        assert!(!rendered.ends_with("\n\n"));
        let parsed = parse_document(&rendered);
        assert!(
            parsed.blocks[0].request.is_ok(),
            "{:?}",
            parsed.blocks[0].request
        );
        assert_eq!(parsed.blocks[0].request_id, None);
        assert_eq!(parsed.blocks[0].request.as_ref().unwrap().body, None);
    }
}
