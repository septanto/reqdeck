use super::{
    BlockLayout, Document, HeaderSpan, Preamble, Request, RequestBlock, UNNAMED_REQUEST,
    edit::token_ranges,
};
use anyhow::{Result, bail};
use std::ops::Range;

/// Parse blocks independently: a malformed neighbouring request must not prevent sending.
pub fn parse(source: &str) -> Vec<RequestBlock> {
    parse_document(source).blocks
}

/// Structural classification of a single line in a `.http` file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HttpLineKind {
    /// `### ...` block separator.
    Separator,
    /// Comment (`#` or `//`) inside a block preamble (may be a `# @name` directive).
    PreambleComment,
    /// `@name = value` declaration inside a block preamble.
    PreambleVariable,
    /// Blank line inside a block preamble.
    PreambleBlank,
    /// First non-preamble line of a request block (method + URL or bare URL).
    RequestLine,
    /// Comment (`#` or `//`) inside the header/query section.
    HeaderComment,
    /// Query continuation (`?...` or `&...`) inside the header section.
    QueryContinuation,
    /// Header line inside the header section.
    Header,
    /// Blank line separating headers from body.
    BodySeparator,
    /// Line inside the request body.
    Body,
}

/// One scanned line from a `.http` document with its 1-based line number, exact byte offset
/// in the original source (accounting for any leading UTF-8 BOM), raw slice (including line
/// ending), and structural [`HttpLineKind`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct HttpLine<'a> {
    pub line_number: usize,
    pub offset: usize,
    pub text: &'a str,
    pub kind: HttpLineKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScanSection {
    Preamble,
    Headers,
    Body,
}

/// Shared line-by-line structural scanner for `.http` files, used by `env`, `highlight`, and `http_lang`.
pub(crate) struct HttpLineIter<'a> {
    lines: std::str::SplitInclusive<'a, char>,
    offset: usize,
    line_number: usize,
    section: ScanSection,
}

impl<'a> Iterator for HttpLineIter<'a> {
    type Item = HttpLine<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let text = self.lines.next()?;
        let offset = self.offset;
        self.offset += text.len();
        self.line_number += 1;
        let line_number = self.line_number;
        let trimmed = text.trim_start();

        let kind = if trimmed.starts_with("###") {
            self.section = ScanSection::Preamble;
            HttpLineKind::Separator
        } else {
            match self.section {
                ScanSection::Preamble => {
                    if trimmed.is_empty() {
                        HttpLineKind::PreambleBlank
                    } else if trimmed.starts_with('#') || trimmed.starts_with("//") {
                        HttpLineKind::PreambleComment
                    } else if trimmed.starts_with('@') {
                        HttpLineKind::PreambleVariable
                    } else {
                        self.section = ScanSection::Headers;
                        HttpLineKind::RequestLine
                    }
                }
                ScanSection::Headers => {
                    if trimmed.is_empty() {
                        self.section = ScanSection::Body;
                        HttpLineKind::BodySeparator
                    } else if trimmed.starts_with('#') || trimmed.starts_with("//") {
                        HttpLineKind::HeaderComment
                    } else if trimmed.starts_with(['?', '&']) {
                        HttpLineKind::QueryContinuation
                    } else {
                        HttpLineKind::Header
                    }
                }
                ScanSection::Body => HttpLineKind::Body,
            }
        };

        Some(HttpLine {
            line_number,
            offset,
            text,
            kind,
        })
    }
}

/// Scan the structural sections of a `.http` document line by line, skipping any leading UTF-8 BOM.
pub(crate) fn scan_http_lines(source: &str) -> HttpLineIter<'_> {
    let (bom_len, content) = crate::split_utf8_bom(source);
    HttpLineIter {
        lines: content.split_inclusive('\n'),
        offset: bom_len,
        line_number: 0,
        section: ScanSection::Preamble,
    }
}

/// Role of a line inside a `multipart/*` request body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MultipartLineRole {
    /// `--<boundary>` opening a new part (following lines until blank line are part headers).
    Delimiter,
    /// `--<boundary>--` closing the multipart body.
    Closing,
    /// Inside a part's header section.
    PartHeader,
    /// Inside a part's body (or outside any delimiter).
    PartBody,
}

/// Enriched `.http` line scanner wrapping [`scan_http_lines`] that tracks per-block
/// `Content-Type` JSON/multipart classification, leading JSON body sniffing, and
/// `--boundary` part header vs body states. Shared by `highlight`, `folding`, and `http_lang`.
pub(crate) struct HttpBlockScanner<'a> {
    inner: HttpLineIter<'a>,
    json_content_type: Option<bool>,
    multipart_boundary: Option<String>,
    in_body: bool,
    body_is_json: Option<bool>,
    mp_in_headers: bool,
}

impl<'a> HttpBlockScanner<'a> {
    pub(crate) fn new(source: &'a str) -> Self {
        Self {
            inner: scan_http_lines(source),
            json_content_type: None,
            multipart_boundary: None,
            in_body: false,
            body_is_json: None,
            mp_in_headers: false,
        }
    }

    pub(crate) fn json_content_type(&self) -> Option<bool> {
        self.json_content_type
    }

    pub(crate) fn multipart_boundary(&self) -> Option<&str> {
        self.multipart_boundary.as_deref()
    }

    pub(crate) fn in_body(&self) -> bool {
        self.in_body
    }

    pub(crate) fn body_is_json(&self) -> Option<bool> {
        self.body_is_json
    }

    /// Advance to the next line, updating block-level `Content-Type`, JSON-sniff, and
    /// multipart state. Returns `(line, multipart_role)` where `multipart_role` is `Some`
    /// only for [`HttpLineKind::Body`] lines of a multipart request.
    pub(crate) fn next_line(&mut self) -> Option<(HttpLine<'a>, Option<MultipartLineRole>)> {
        let line = self.inner.next()?;
        let mut mp_role = None;
        match line.kind {
            HttpLineKind::Separator | HttpLineKind::RequestLine => {
                self.json_content_type = None;
                self.multipart_boundary = None;
                self.in_body = false;
                self.body_is_json = None;
                self.mp_in_headers = false;
            }
            HttpLineKind::Header => {
                if let Some(colon) = line.text.find(':')
                    && line.text[..colon]
                        .trim()
                        .eq_ignore_ascii_case("content-type")
                {
                    let val = &line.text[colon + 1..];
                    self.json_content_type = crate::response_format::is_json_content_type(val);
                    self.multipart_boundary =
                        crate::body::extract_multipart_boundary_from_value(val.trim());
                }
            }
            HttpLineKind::BodySeparator => {
                self.in_body = true;
                self.body_is_json = if self.multipart_boundary.is_some() {
                    Some(false)
                } else {
                    self.json_content_type
                };
                self.mp_in_headers = false;
            }
            HttpLineKind::Body => {
                if let Some(boundary) = self.multipart_boundary.as_deref() {
                    let stripped = line.text.trim_end_matches(['\r', '\n']);
                    if let Some(rest) = stripped.strip_prefix("--") {
                        if rest == boundary {
                            self.mp_in_headers = true;
                            mp_role = Some(MultipartLineRole::Delimiter);
                        } else if rest.strip_suffix("--") == Some(boundary) {
                            self.mp_in_headers = false;
                            mp_role = Some(MultipartLineRole::Closing);
                        }
                    }
                    if mp_role.is_none() {
                        if self.mp_in_headers && stripped.trim().is_empty() {
                            self.mp_in_headers = false;
                            mp_role = Some(MultipartLineRole::PartBody);
                        } else if self.mp_in_headers {
                            mp_role = Some(MultipartLineRole::PartHeader);
                        } else {
                            mp_role = Some(MultipartLineRole::PartBody);
                        }
                    }
                } else if self.body_is_json.is_none() {
                    self.body_is_json = crate::http_lang::sniff_json_body_line(line.text);
                }
            }
            HttpLineKind::PreambleComment
            | HttpLineKind::PreambleVariable
            | HttpLineKind::PreambleBlank
            | HttpLineKind::HeaderComment
            | HttpLineKind::QueryContinuation => {}
        }
        Some((line, mp_role))
    }
}

/// Parse a `.http` document into an optional leading preamble and independent request blocks,
/// recording exact byte and line ranges for lossless slice editing.
pub fn parse_document(source: &str) -> Document {
    let (bom_len, content) = crate::split_utf8_bom(source);
    let mut lines: Vec<&str> = content.split_inclusive('\n').collect();
    if content.is_empty() || content.ends_with('\n') {
        lines.push("");
    }
    let mut offsets = Vec::with_capacity(lines.len() + 1);
    offsets.push(bom_len);
    for line in &lines {
        offsets.push(offsets.last().unwrap() + line.len());
    }
    let mut starts = vec![0];
    for (i, line) in lines.iter().enumerate() {
        if i != 0 && line.trim_start().starts_with("###") {
            starts.push(i);
        }
    }
    starts.push(lines.len());

    let mut preamble = None;
    let mut blocks = Vec::new();
    for bounds in starts.windows(2) {
        let range = bounds[0]..bounds[1];
        let separator = lines[range.start].trim().strip_prefix("###");
        if separator.is_none() && lines[range.clone()].iter().all(|line| is_preamble(line)) {
            let bytes = offsets[range.start]..offsets[range.end];
            if !source[bytes.clone()].trim().is_empty() {
                preamble = Some(Preamble {
                    bytes,
                    variable_names: extract_preamble_variables(&lines[range]),
                });
            }
            continue;
        }
        let has_separator = separator.is_some();
        let name = separator
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(UNNAMED_REQUEST)
            .to_owned();
        let body_start_line = range.start + usize::from(has_separator);
        let bytes = offsets[range.start]..offsets[range.end];
        let body_bytes = offsets[body_start_line]..offsets[range.end];
        let (request_id, request, layout) =
            match parse_block_request_id(&lines, body_start_line..range.end) {
                Ok(request_id) => match parse_request(
                    source,
                    &lines,
                    &offsets,
                    range.start,
                    body_start_line..range.end,
                ) {
                    Ok((req, layout)) => (request_id, Ok(req), Some(layout)),
                    Err(error) => (request_id, Err(error), None),
                },
                Err(error) => (None, Err(error), None),
            };
        blocks.push(RequestBlock {
            name,
            request_id,
            lines: range,
            bytes,
            body_bytes,
            body_start_line,
            has_separator,
            request,
            layout,
        });
    }
    Document { preamble, blocks }
}

fn extract_preamble_variables(lines: &[&str]) -> Vec<String> {
    let mut names = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if let Some(declaration) = trimmed.strip_prefix('@')
            && let Some((name, _)) = declaration.split_once('=')
        {
            let name = name.trim();
            if crate::env::is_valid_name(name) && !names.iter().any(|existing| existing == name) {
                names.push(name.to_owned());
            }
        }
    }
    names
}

fn strip_one_eol(line: &str) -> &str {
    line.strip_suffix("\r\n")
        .or_else(|| line.strip_suffix('\n'))
        .unwrap_or(line)
}

/// Trim trailing whitespace-only lines and the final line terminator (`\r\n` or `\n`)
/// from an inline `.http` request body, keeping internal blank lines verbatim.
pub fn trim_trailing_body_whitespace(text: &str) -> &str {
    let content_end = text.trim_end().len();
    if content_end == 0 {
        return "";
    }
    let rest = &text[content_end..];
    match rest.find('\n') {
        Some(newline) => {
            let same_line = &rest[..newline];
            let same_line = same_line.strip_suffix('\r').unwrap_or(same_line);
            &text[..content_end + same_line.len()]
        }
        None => text,
    }
}

fn comment(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with('#') || line.starts_with("//")
}

fn is_preamble(line: &str) -> bool {
    line.trim().is_empty() || comment(line) || line.trim_start().starts_with('@')
}

/// Inspect a comment line for `# @name <id>` / `// @name <id>`.
/// Returns `None` for ordinary comments (including `# @namespace ...`).
pub fn parse_name_directive(line: &str) -> Option<std::result::Result<&str, String>> {
    let trimmed = line.trim();
    if trimmed.starts_with("###") {
        return None;
    }
    let after_comment = trimmed
        .strip_prefix('#')
        .or_else(|| trimmed.strip_prefix("//"))?
        .trim_start();
    let after_tag = after_comment.strip_prefix("@name")?;
    if !after_tag.is_empty() && !after_tag.starts_with(char::is_whitespace) {
        return None;
    }
    let id = after_tag.trim();
    if id.is_empty() {
        return Some(Err("Expected request name after @name".into()));
    }
    if !crate::response_ref::is_valid_request_id(id) {
        return Some(Err(format!("Invalid @name identifier: {id}")));
    }
    Some(Ok(id))
}

fn parse_block_request_id(
    lines: &[&str],
    range: Range<usize>,
) -> std::result::Result<Option<String>, String> {
    let end = range
        .clone()
        .find(|&i| !is_preamble(lines[i]))
        .unwrap_or(range.end);
    let mut found: Option<String> = None;
    for (i, line) in lines.iter().enumerate().take(end).skip(range.start) {
        if let Some(directive) = parse_name_directive(line) {
            let id = directive.map_err(|error| format!("Line {}: {error}", i + 1))?;
            if found.is_some() {
                return Err(format!(
                    "Line {}: duplicate @name directive in block",
                    i + 1
                ));
            }
            found = Some(id.to_owned());
        }
    }
    Ok(found)
}

pub(super) const KNOWN_METHODS: &[&str] = &[
    "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE", "CONNECT",
];

fn supported_version(version: &str) -> bool {
    matches!(version, "HTTP/1.0" | "HTTP/1.1" | "HTTP/2" | "HTTP/2.0")
}

/// Known methods are uppercased. A leading absolute URL is `GET`. Custom methods
/// such as `PROPFIND` are preserved exactly and are not rejected.
fn parse_request_line(parts: &[&str]) -> Result<(String, String, Option<String>)> {
    let Some(first) = parts.first().copied() else {
        bail!("Expected METHOD URL [HTTP/version]");
    };
    if first.starts_with("http://") || first.starts_with("https://") {
        return match parts.len() {
            1 => Ok(("GET".into(), first.into(), None)),
            2 if supported_version(parts[1]) => {
                Ok(("GET".into(), first.into(), Some(parts[1].into())))
            }
            2 => bail!("Unsupported HTTP version: {}", parts[1]),
            _ => bail!("Expected URL [HTTP/version]"),
        };
    }
    if !(2..=3).contains(&parts.len()) {
        bail!("Expected METHOD URL [HTTP/version]");
    }
    let version = parts.get(2).map(|value| (*value).to_owned());
    if let Some(version) = &version
        && !supported_version(version)
    {
        bail!("Unsupported HTTP version: {version}");
    }
    let method = super::normalize_method(first);
    Ok((method, parts[1].into(), version))
}

fn parse_request(
    source: &str,
    lines: &[&str],
    offsets: &[usize],
    block_start_line: usize,
    range: Range<usize>,
) -> std::result::Result<(Request, BlockLayout), String> {
    let Some(first) = range.clone().find(|&i| !is_preamble(lines[i])) else {
        return Err(format!(
            "Line {}: No request line in this block",
            block_start_line + 1
        ));
    };
    let first_line_no_nl = lines[first].trim_end_matches(['\r', '\n']);
    let tokens = token_ranges(first_line_no_nl, offsets[first]);
    let parts: Vec<&str> = tokens.iter().map(|(_, text)| *text).collect();
    let (method, mut url, version) =
        parse_request_line(&parts).map_err(|error| format!("Line {}: {error:#}", first + 1))?;
    let (method_range, url_range) =
        if tokens[0].1.starts_with("http://") || tokens[0].1.starts_with("https://") {
            (None, tokens[0].0.clone())
        } else {
            (Some(tokens[0].0.clone()), tokens[1].0.clone())
        };

    let block_end = offsets[range.end];
    let mut query_continuations = Vec::new();
    let mut headers = Vec::new();
    let mut header_spans = Vec::new();
    let mut body_separator = None;
    let mut body_bytes = None;
    let mut body = None;

    for i in first + 1..range.end {
        let line_start = offsets[i];
        let line_end = offsets[i + 1];
        let line = lines[i].trim_end_matches(['\r', '\n']);
        let content_end = line_start + line.len();
        if line.trim().is_empty() {
            if line_start < line_end {
                body_separator = Some(line_start..line_end);
                // Trailing blank lines and the final line terminator are structural
                // (block/file separation), not payload.
                if let Some(last_body_line) = (i + 1..range.end)
                    .rev()
                    .find(|&j| !lines[j].trim().is_empty())
                {
                    let body_end =
                        offsets[last_body_line] + strip_one_eol(lines[last_body_line]).len();
                    body_bytes = Some(line_end..body_end);
                    // Body bytes, including whitespace and comment-like content, are literal.
                    body = Some(source[line_end..body_end].to_owned());
                }
            }
            break;
        }
        if comment(line) {
            continue;
        }
        // Continuations are checked before the header split so `?a=b:c` is not a header.
        let trimmed = line.trim();
        if trimmed.starts_with(['?', '&']) {
            url.push_str(trimmed);
            query_continuations.push(line_start..line_end);
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(format!(
                "Line {}: Invalid header: expected Name: value",
                i + 1
            ));
        };
        if name.trim().is_empty() {
            return Err(format!("Line {}: Empty header name", i + 1));
        }
        headers.push((name.trim().to_owned(), value.trim().to_owned()));
        header_spans.push(HeaderSpan {
            line_bytes: line_start..line_end,
            content_bytes: line_start..content_end,
        });
    }

    let header_insert_offset = body_separator.as_ref().map_or(block_end, |sep| sep.start);
    let layout = BlockLayout {
        method_range,
        url_range,
        query_continuations,
        headers: header_spans,
        header_insert_offset,
        body_separator,
        body_bytes,
    };

    Ok((
        Request {
            method,
            url,
            version,
            headers,
            body,
        },
        layout,
    ))
}

#[cfg(kani)]
mod kani_proofs {
    use super::*;

    fn any_body_byte() -> u8 {
        match kani::any::<u8>() & 0b11 {
            0 => b'a',
            1 => b' ',
            2 => b'\r',
            _ => b'\n',
        }
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn strip_one_eol_removes_at_most_one_terminator() {
        let mut bytes = [b'a'; 4];
        for slot in &mut bytes {
            *slot = any_body_byte();
        }
        let len: usize = kani::any();
        kani::assume(len <= bytes.len());
        // SAFETY: Every byte is ASCII (`'a'`, `' '`, `'\r'`, or `'\n'`).
        let text = unsafe { std::str::from_utf8_unchecked(&bytes[..len]) };

        let stripped = strip_one_eol(text);
        assert!(text.starts_with(stripped));
        if text.ends_with("\r\n") {
            assert_eq!(stripped.len(), text.len() - 2);
        } else if text.ends_with('\n') {
            assert_eq!(stripped.len(), text.len() - 1);
        } else {
            assert_eq!(stripped, text);
        }
    }

    #[kani::proof]
    #[kani::unwind(7)]
    fn trim_trailing_body_whitespace_is_idempotent_and_bounded() {
        let mut bytes = [b'a'; 5];
        for slot in &mut bytes {
            *slot = any_body_byte();
        }
        let len: usize = kani::any();
        kani::assume(len <= bytes.len());
        // SAFETY: Every byte is ASCII (`'a'`, `' '`, `'\r'`, or `'\n'`).
        let text = unsafe { std::str::from_utf8_unchecked(&bytes[..len]) };

        let trimmed = trim_trailing_body_whitespace(text);
        assert!(text.starts_with(trimmed));
        assert_eq!(trim_trailing_body_whitespace(trimmed), trimmed);
        assert_eq!(trimmed.is_empty(), text.trim().is_empty());
        assert!(!trimmed.ends_with('\n'));
    }
}
