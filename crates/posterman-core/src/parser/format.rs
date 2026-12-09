use super::Request;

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
            let trimmed = title.trim();
            if trimmed.is_empty() {
                out.push_str("###");
            } else {
                out.push_str("### ");
                out.push_str(trimmed);
            }
            out.push_str(eol);
        }
        for comment in fmt.comments {
            out.push_str("# ");
            out.push_str(comment);
            out.push_str(eol);
        }
        if let Some(id) = fmt.request_id {
            out.push_str("# @name ");
            out.push_str(id);
            out.push_str(eol);
        }
        out.push_str(&self.method);
        out.push(' ');
        out.push_str(&self.url);
        if let Some(version) = &self.version {
            out.push(' ');
            out.push_str(version);
        }
        out.push_str(eol);
        for line in fmt.query_lines {
            out.push_str("  ");
            out.push_str(line);
            out.push_str(eol);
        }
        for line in fmt.commented_query_lines {
            out.push_str("  # ");
            out.push_str(line);
            out.push_str(eol);
        }
        for (name, value) in &self.headers {
            out.push_str(name);
            if value.is_empty() {
                out.push(':');
            } else {
                out.push_str(": ");
                out.push_str(value);
            }
            out.push_str(eol);
        }
        if let Some(body) = &self.body {
            out.push_str(eol);
            out.push_str(body);
            if !body.ends_with('\n') {
                out.push_str(eol);
            }
        }
        out
    }
}
