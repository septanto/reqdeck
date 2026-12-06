use anyhow::{Result, bail};
use std::ops::Range;

pub const UNNAMED_REQUEST: &str = "Unnamed request";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub version: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preamble {
    /// Zero-based line range of leading comments / `@var` lines before the first block.
    pub lines: Range<usize>,
    /// Byte range into the source string.
    pub bytes: Range<usize>,
    /// Variable names declared in the preamble (in appearance order, deduplicated).
    pub variable_names: Vec<String>,
}

#[derive(Debug)]
pub struct RequestBlock {
    pub name: String,
    /// Optional `# @name <id>` identifier declared in the block preamble.
    pub request_id: Option<String>,
    /// Zero-based lines, including the separator and the final cursor position.
    pub lines: Range<usize>,
    /// Byte range of the full block (including its `###` separator line, if any).
    pub bytes: Range<usize>,
    /// Byte range of the editable body after the `###` separator line (equals `bytes` when `has_separator` is false).
    pub body_bytes: Range<usize>,
    /// Zero-based starting line of `body_bytes` (used for real file line numbers in card gutters).
    pub body_start_line: usize,
    /// Whether this block starts with a `###` separator line.
    pub has_separator: bool,
    pub request: Result<Request, String>,
}

#[derive(Debug)]
pub struct Document {
    pub preamble: Option<Preamble>,
    pub blocks: Vec<RequestBlock>,
}

pub fn cursor_line(text: &str, character_index: usize) -> usize {
    text.chars()
        .take(character_index)
        .filter(|&ch| ch == '\n')
        .count()
}

pub fn block_at_cursor(blocks: &[RequestBlock], line: usize) -> Option<&RequestBlock> {
    blocks.iter().find(|block| block.lines.contains(&line))
}

/// Parse blocks independently: a malformed neighbouring request must not prevent sending.
pub fn parse(source: &str) -> Vec<RequestBlock> {
    parse_document(source).blocks
}

/// Parse a `.http` document into an optional leading preamble and independent request blocks,
/// recording exact byte and line ranges for lossless slice editing.
pub fn parse_document(source: &str) -> Document {
    let mut lines: Vec<&str> = source.split_inclusive('\n').collect();
    if source.is_empty() || source.ends_with('\n') {
        lines.push("");
    }
    let mut offsets = Vec::with_capacity(lines.len() + 1);
    offsets.push(0);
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
                    lines: range.clone(),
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
        let (request_id, request) = match parse_block_request_id(&lines, body_start_line..range.end)
        {
            Ok(request_id) => {
                let request = parse_request(source, &lines, &offsets, body_start_line..range.end)
                    .map_err(|error| format!("Line {}: {error:#}", range.start + 1));
                (request_id, request)
            }
            Err(error) => (None, Err(error)),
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
        });
    }
    Document { preamble, blocks }
}

/// Return the explicit title written after `###` on `block`'s separator line,
/// or `None` if the block has no `###` separator or has a bare `###` line.
pub fn explicit_block_title<'a>(source: &'a str, block: &RequestBlock) -> Option<&'a str> {
    if !block.has_separator {
        return None;
    }
    source[block.bytes.start..block.body_bytes.start]
        .trim()
        .strip_prefix("###")
        .map(str::trim)
        .filter(|title| !title.is_empty())
}

/// Rename a request block's `###` heading in place, preserving line endings, body,
/// and neighbouring block boundaries. When `block.has_separator` is `false`, a
/// `### <title>` separator line is prepended if `new_name` is non-empty.
/// Returns `true` if `source` was modified.
pub fn rename_block(source: &mut String, block: &RequestBlock, new_name: &str) -> bool {
    let title = sanitize_block_title(new_name);
    if block.has_separator {
        let sep_range = block.bytes.start..block.body_bytes.start;
        let sep_line = &source[sep_range.clone()];
        let line_ending = if sep_line.ends_with("\r\n") {
            "\r\n"
        } else if sep_line.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        let replacement = if title.is_empty() {
            format!("###{line_ending}")
        } else {
            format!("### {title}{line_ending}")
        };
        if replacement == sep_line {
            return false;
        }
        source.replace_range(sep_range, &replacement);
        true
    } else {
        if title.is_empty() {
            return false;
        }
        let line_ending = if source.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let prefix = format!("### {title}{line_ending}");
        source.insert_str(block.bytes.start, &prefix);
        true
    }
}

fn sanitize_block_title(raw: &str) -> String {
    let single_line: String = raw
        .chars()
        .map(|ch| if ch == '\r' || ch == '\n' { ' ' } else { ch })
        .collect();
    let trimmed = single_line.trim();
    let stripped = match trimmed.strip_prefix("###") {
        Some(rest) if rest.is_empty() || rest.starts_with(char::is_whitespace) => rest.trim(),
        _ => trimmed,
    };
    stripped.to_owned()
}

/// Replace the editable body slice of `block` inside `source`, preserving neighbouring
/// `###` block boundaries and EOF trailing-newline fidelity.
pub fn replace_block_body(source: &mut String, block: &RequestBlock, new_body: &str) {
    let has_following = block.body_bytes.end < source.len();
    let needs_leading_newline = block.has_separator
        && !source[..block.body_bytes.start].ends_with('\n')
        && !new_body.is_empty();
    let needs_trailing_newline = has_following && !new_body.is_empty() && !new_body.ends_with('\n');
    if !needs_leading_newline && !needs_trailing_newline {
        source.replace_range(block.body_bytes.clone(), new_body);
        return;
    }
    let mut replacement = String::with_capacity(
        new_body.len() + usize::from(needs_leading_newline) + usize::from(needs_trailing_newline),
    );
    if needs_leading_newline {
        replacement.push('\n');
    }
    replacement.push_str(new_body);
    if needs_trailing_newline {
        replacement.push('\n');
    }
    source.replace_range(block.body_bytes.clone(), &replacement);
}

struct HeaderSpan {
    line_bytes: Range<usize>,
    content_bytes: Range<usize>,
}

struct BlockLayout {
    method_range: Option<Range<usize>>,
    url_range: Range<usize>,
    query_continuations: Vec<Range<usize>>,
    headers: Vec<HeaderSpan>,
    header_insert_offset: usize,
    body_separator: Option<Range<usize>>,
    body_bytes: Option<Range<usize>>,
}

fn detect_eol(source: &str) -> &'static str {
    if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn token_ranges(line: &str, base_offset: usize) -> Vec<(Range<usize>, &str)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (idx, ch) in line.char_indices() {
        if ch.is_whitespace() {
            if let Some(s) = start.take() {
                out.push(((base_offset + s)..(base_offset + idx), &line[s..idx]));
            }
        } else if start.is_none() {
            start = Some(idx);
        }
    }
    if let Some(s) = start {
        out.push(((base_offset + s)..(base_offset + line.len()), &line[s..]));
    }
    out
}

fn analyze_block_layout(source: &str, block: &RequestBlock) -> Option<BlockLayout> {
    let base = block.body_bytes.start;
    let end = block.body_bytes.end;
    let slice = source.get(base..end)?;
    let lines: Vec<&str> = slice.split_inclusive('\n').collect();
    if lines.is_empty() {
        return None;
    }
    let mut offsets = Vec::with_capacity(lines.len() + 1);
    offsets.push(base);
    for line in &lines {
        offsets.push(offsets.last().unwrap() + line.len());
    }

    let first = (0..lines.len()).find(|&i| !is_preamble(lines[i]))?;
    let first_line_no_nl = lines[first].trim_end_matches(['\r', '\n']);
    let tokens = token_ranges(first_line_no_nl, offsets[first]);
    let parts: Vec<&str> = tokens.iter().map(|(_, text)| *text).collect();
    parse_request_line(&parts).ok()?;

    let (method_range, url_range) =
        if tokens[0].1.starts_with("http://") || tokens[0].1.starts_with("https://") {
            (None, tokens[0].0.clone())
        } else {
            (Some(tokens[0].0.clone()), tokens[1].0.clone())
        };

    let mut query_continuations = Vec::new();
    let mut headers = Vec::new();
    let mut body_separator = None;
    let mut body_bytes = None;

    for i in (first + 1)..lines.len() {
        let line_start = offsets[i];
        let line_end = offsets[i + 1];
        let line_no_nl = lines[i].trim_end_matches(['\r', '\n']);
        let content_end = line_start + line_no_nl.len();
        if line_no_nl.trim().is_empty() {
            body_separator = Some(line_start..line_end);
            if line_end < end {
                body_bytes = Some(line_end..end);
            }
            break;
        }
        if comment(line_no_nl) {
            continue;
        }
        let trimmed = line_no_nl.trim();
        if trimmed.starts_with(['?', '&']) {
            query_continuations.push(line_start..line_end);
            continue;
        }
        let (name, _) = line_no_nl.split_once(':')?;
        if name.trim().is_empty() {
            return None;
        }
        headers.push(HeaderSpan {
            line_bytes: line_start..line_end,
            content_bytes: line_start..content_end,
        });
    }

    let header_insert_offset = body_separator.as_ref().map_or(end, |sep| sep.start);

    Some(BlockLayout {
        method_range,
        url_range,
        query_continuations,
        headers,
        header_insert_offset,
        body_separator,
        body_bytes,
    })
}

/// Return the editable body text slice for a valid request block and whether a single
/// trailing newline separating a following `###` block was stripped for display.
pub fn editable_request_body<'a>(source: &'a str, block: &RequestBlock) -> Option<(&'a str, bool)> {
    let layout = analyze_block_layout(source, block)?;
    let range = layout.body_bytes?;
    let raw = &source[range];
    let has_following = block.body_bytes.end < source.len();
    if has_following {
        if let Some(stripped) = raw.strip_suffix("\r\n") {
            Some((stripped, true))
        } else if let Some(stripped) = raw.strip_suffix('\n') {
            Some((stripped, true))
        } else {
            Some((raw, false))
        }
    } else {
        Some((raw, false))
    }
}

/// Update the HTTP method of a valid request block in place, preserving URL, HTTP version,
/// comments, headers, body, and line endings. Returns `true` if `source` changed.
pub fn set_request_method(source: &mut String, block: &RequestBlock, new_method: &str) -> bool {
    let trimmed = new_method.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_whitespace)
        || trimmed.starts_with('#')
        || trimmed.starts_with("//")
        || trimmed.starts_with('@')
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
    {
        return false;
    }
    let normalized = if KNOWN_METHODS
        .iter()
        .any(|method| method.eq_ignore_ascii_case(trimmed))
    {
        trimmed.to_ascii_uppercase()
    } else {
        trimmed.to_owned()
    };
    let Some(layout) = analyze_block_layout(source, block) else {
        return false;
    };
    if let Some(range) = layout.method_range {
        if source[range.clone()] == normalized {
            return false;
        }
        source.replace_range(range, &normalized);
        true
    } else {
        if normalized == "GET" {
            return false;
        }
        source.insert_str(layout.url_range.start, &format!("{normalized} "));
        true
    }
}

/// Update the URL of a valid request block in place, folding any active `?`/`&` query
/// continuation lines while preserving comments, HTTP version, headers, and body.
/// Returns `true` if `source` changed.
pub fn set_request_url(source: &mut String, block: &RequestBlock, new_url: &str) -> bool {
    let trimmed = new_url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let Some(layout) = analyze_block_layout(source, block) else {
        return false;
    };
    if layout.query_continuations.is_empty() && source[layout.url_range.clone()] == *trimmed {
        return false;
    }
    // Remove active query continuation lines after the request line in reverse byte order first
    // so `layout.url_range` remains valid.
    for range in layout.query_continuations.into_iter().rev() {
        source.replace_range(range, "");
    }
    if layout.method_range.is_none()
        && !(trimmed.starts_with("http://") || trimmed.starts_with("https://"))
    {
        source.replace_range(layout.url_range, &format!("GET {trimmed}"));
    } else {
        source.replace_range(layout.url_range, trimmed);
    }
    true
}

fn sanitize_header_part(raw: &str) -> String {
    raw.chars()
        .map(|ch| if ch == '\r' || ch == '\n' { ' ' } else { ch })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn is_valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(':')
        && !name.starts_with('#')
        && !name.starts_with("//")
        && !name.starts_with(['?', '&'])
}

/// Update header `header_index` of a valid request block in place, preserving surrounding
/// comments, other headers, body, and line endings. Returns `true` if `source` changed.
pub fn set_request_header(
    source: &mut String,
    block: &RequestBlock,
    header_index: usize,
    new_name: &str,
    new_value: &str,
) -> bool {
    let name = sanitize_header_part(new_name);
    if !is_valid_header_name(&name) {
        return false;
    }
    let value = sanitize_header_part(new_value);
    let Some(layout) = analyze_block_layout(source, block) else {
        return false;
    };
    let Some(header) = layout.headers.get(header_index) else {
        return false;
    };
    let replacement = if value.is_empty() {
        format!("{name}:")
    } else {
        format!("{name}: {value}")
    };
    if source[header.content_bytes.clone()] == replacement {
        return false;
    }
    source.replace_range(header.content_bytes.clone(), &replacement);
    true
}

/// Append a new header line to a valid request block before any body or following `###` block.
/// Returns `true` if `source` changed.
pub fn add_request_header(
    source: &mut String,
    block: &RequestBlock,
    name: &str,
    value: &str,
) -> bool {
    let name = sanitize_header_part(name);
    if !is_valid_header_name(&name) {
        return false;
    }
    let value = sanitize_header_part(value);
    let Some(layout) = analyze_block_layout(source, block) else {
        return false;
    };
    let eol = detect_eol(source);
    let offset = layout.header_insert_offset;
    let has_prev_nl = offset == 0 || source[..offset].ends_with('\n');
    let line = if value.is_empty() {
        format!("{name}:")
    } else {
        format!("{name}: {value}")
    };
    let mut insertion = String::new();
    if !has_prev_nl {
        insertion.push_str(eol);
    }
    insertion.push_str(&line);
    if offset < source.len() || has_prev_nl {
        insertion.push_str(eol);
    }
    source.insert_str(offset, &insertion);
    true
}

/// Remove header `header_index` from a valid request block in place.
/// Returns `true` if `source` changed.
pub fn remove_request_header(
    source: &mut String,
    block: &RequestBlock,
    header_index: usize,
) -> bool {
    let Some(layout) = analyze_block_layout(source, block) else {
        return false;
    };
    let Some(header) = layout.headers.get(header_index) else {
        return false;
    };
    source.replace_range(header.line_bytes.clone(), "");
    true
}

/// Replace, add, or clear the literal request body of a valid request block in place,
/// preserving headers, comments, line endings, and neighbouring `###` block boundaries.
/// Returns `true` if `source` changed.
pub fn set_request_body(source: &mut String, block: &RequestBlock, new_body: &str) -> bool {
    let Some(layout) = analyze_block_layout(source, block) else {
        return false;
    };
    let eol = detect_eol(source);
    let has_following = block.body_bytes.end < source.len();

    if new_body.is_empty() {
        let Some(body_range) = layout.body_bytes else {
            return false;
        };
        if has_following {
            source.replace_range(body_range, "");
        } else if let Some(sep_range) = layout.body_separator {
            source.replace_range(sep_range.start..body_range.end, "");
        } else {
            source.replace_range(body_range, "");
        }
        return true;
    }

    let needs_trailing_nl = has_following && !new_body.ends_with('\n');
    if let Some(body_range) = layout.body_bytes {
        let mut replacement =
            String::with_capacity(new_body.len() + if needs_trailing_nl { eol.len() } else { 0 });
        replacement.push_str(new_body);
        if needs_trailing_nl {
            replacement.push_str(eol);
        }
        if source[body_range.clone()] == replacement {
            return false;
        }
        source.replace_range(body_range, &replacement);
        return true;
    }

    if let Some(sep_range) = layout.body_separator {
        let needs_sep_nl = !source[..sep_range.end].ends_with('\n');
        let mut insertion = String::with_capacity(
            new_body.len()
                + if needs_sep_nl { eol.len() } else { 0 }
                + if needs_trailing_nl { eol.len() } else { 0 },
        );
        if needs_sep_nl {
            insertion.push_str(eol);
        }
        insertion.push_str(new_body);
        if needs_trailing_nl {
            insertion.push_str(eol);
        }
        source.insert_str(sep_range.end, &insertion);
        return true;
    }

    let offset = block.body_bytes.end;
    let needs_prev_nl = !source[..offset].ends_with('\n');
    let mut insertion = String::new();
    if needs_prev_nl {
        insertion.push_str(eol);
    }
    insertion.push_str(eol);
    insertion.push_str(new_body);
    if needs_trailing_nl {
        insertion.push_str(eol);
    }
    source.insert_str(offset, &insertion);
    true
}

/// Replace the leading preamble slice inside `source`, keeping a following `###`
/// separator on its own line.
pub fn replace_preamble(source: &mut String, preamble: &Preamble, new_preamble: &str) {
    let has_following = preamble.bytes.end < source.len();
    let needs_trailing_newline =
        has_following && !new_preamble.is_empty() && !new_preamble.ends_with('\n');
    if !needs_trailing_newline {
        source.replace_range(preamble.bytes.clone(), new_preamble);
        return;
    }
    let mut replacement = String::with_capacity(new_preamble.len() + 1);
    replacement.push_str(new_preamble);
    replacement.push('\n');
    source.replace_range(preamble.bytes.clone(), &replacement);
}

/// Append a new `### <name>` request block at the end of `source` and return its
/// zero-based block index.
pub fn append_request(source: &mut String, name: &str) -> usize {
    let heading = name.trim();
    let heading = if heading.is_empty() {
        "New request"
    } else {
        heading
    };
    if !source.is_empty() {
        if !source.ends_with('\n') {
            source.push('\n');
        }
        if !source.ends_with("\n\n") {
            source.push('\n');
        }
    }
    let starter_url = if source.contains("{{baseUrl}}") || source.contains("@baseUrl") {
        "{{baseUrl}}/"
    } else {
        "https://example.com"
    };
    source.push_str("### ");
    source.push_str(heading);
    source.push('\n');
    source.push_str("GET ");
    source.push_str(starter_url);
    source.push('\n');
    parse_document(source).blocks.len().saturating_sub(1)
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

const KNOWN_METHODS: &[&str] = &[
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
    let method = if KNOWN_METHODS
        .iter()
        .any(|method| method.eq_ignore_ascii_case(first))
    {
        first.to_ascii_uppercase()
    } else {
        first.to_owned()
    };
    Ok((method, parts[1].into(), version))
}

fn parse_request(
    source: &str,
    lines: &[&str],
    offsets: &[usize],
    range: Range<usize>,
) -> Result<Request> {
    let Some(first) = range.clone().find(|&i| !is_preamble(lines[i])) else {
        bail!("No request line in this block");
    };
    let parts: Vec<_> = lines[first].split_whitespace().collect();
    let (method, mut url, version) = parse_request_line(&parts)?;
    let mut headers = Vec::new();
    let mut body = None;
    for i in first + 1..range.end {
        let line = lines[i].trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() {
            let start = offsets[i + 1];
            let end = offsets[range.end];
            if start < end {
                // Body bytes, including whitespace and comment-like content, are literal.
                body = Some(source[start..end].to_owned());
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
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            bail!("Invalid header on line {}: expected Name: value", i + 1);
        };
        if name.trim().is_empty() {
            bail!("Empty header name on line {}", i + 1);
        }
        headers.push((name.trim().to_owned(), value.trim().to_owned()));
    }
    Ok(Request {
        method,
        url,
        version,
        headers,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_named_blocks_headers_and_literal_body() {
        let text = "# comment\n@baseUrl = ignored-for-now\n### Get user\nGET https://example.test/users HTTP/1.1\n// note\nX-Test: a:b\nX-Test: second\n\n### Create user\nPOST https://example.test/users\nContent-Type: text/plain\n\n# literal body\n// also literal\n\n";
        let blocks = parse(text);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].name, "Get user");
        assert_eq!(blocks[0].lines, 2..8);
        let get = blocks[0].request.as_ref().unwrap();
        assert_eq!(get.version.as_deref(), Some("HTTP/1.1"));
        assert_eq!(
            get.headers,
            [
                ("X-Test".into(), "a:b".into()),
                ("X-Test".into(), "second".into())
            ]
        );
        assert_eq!(get.body, None);
        assert_eq!(
            blocks[1].request.as_ref().unwrap().body.as_deref(),
            Some("# literal body\n// also literal\n\n")
        );
    }

    #[test]
    fn cursor_ranges_include_separator_and_eof() {
        let text = "GET http://a\n\n### second\nGET http://b\n";
        let blocks = parse(text);
        assert_eq!(block_at_cursor(&blocks, 1).unwrap().name, "Unnamed request");
        assert_eq!(block_at_cursor(&blocks, 2).unwrap().name, "second");
        assert_eq!(block_at_cursor(&blocks, 4).unwrap().name, "second");
        assert!(block_at_cursor(&blocks, 5).is_none());
        assert_eq!(cursor_line("é🙂\nGET /", 3), 1);
    }

    #[test]
    fn handles_crlf_and_no_final_newline() {
        let blocks =
            parse("### name\r\nPOST http://example.test\r\nX-Test: yes\r\n\r\nhello\r\nworld");
        let request = blocks[0].request.as_ref().unwrap();
        assert_eq!(request.headers[0].1, "yes");
        assert_eq!(request.body.as_deref(), Some("hello\r\nworld"));
    }

    #[test]
    fn isolates_invalid_and_empty_blocks() {
        let blocks = parse("### broken\nGET\n### valid\nGET http://example.test\n### empty");
        assert!(blocks[0].request.is_err());
        assert!(blocks[1].request.is_ok());
        assert!(blocks[2].request.is_err());
        for text in ["", "# comment\n// note\n@name = value\n"] {
            assert!(parse(text).is_empty());
        }
        assert!(parse("GET http://example.test HTTP/9")[0].request.is_err());
        assert!(
            parse("GET http://example.test\nbroken header")[0]
                .request
                .is_err()
        );
    }

    #[test]
    fn uppercases_known_methods_and_keeps_custom_methods() {
        let blocks = parse("get https://x.test/users HTTP/1.1\n");
        let get = blocks[0].request.as_ref().unwrap();
        assert_eq!(get.method, "GET");
        assert_eq!(get.url, "https://x.test/users");
        assert_eq!(get.version.as_deref(), Some("HTTP/1.1"));

        let blocks = parse("PROPFIND https://x.test/users\n");
        let propfind = blocks[0].request.as_ref().unwrap();
        assert_eq!(propfind.method, "PROPFIND");
        assert_eq!(propfind.url, "https://x.test/users");

        assert!(parse("FOO\n")[0].request.is_err());
        let blocks = parse("propfind https://x.test\n");
        assert_eq!(blocks[0].request.as_ref().unwrap().method, "propfind");
    }

    #[test]
    fn bare_url_is_get_and_may_carry_a_version() {
        let blocks = parse("https://x.test/health\n");
        let bare = blocks[0].request.as_ref().unwrap();
        assert_eq!(bare.method, "GET");
        assert_eq!(bare.url, "https://x.test/health");
        assert_eq!(bare.version, None);

        let blocks = parse("https://x.test/health HTTP/1.1\n");
        let versioned = blocks[0].request.as_ref().unwrap();
        assert_eq!(versioned.method, "GET");
        assert_eq!(versioned.url, "https://x.test/health");
        assert_eq!(versioned.version.as_deref(), Some("HTTP/1.1"));

        let blocks = parse("https://x.test HTTP/9\n");
        let bad_version = blocks[0].request.as_ref().unwrap_err();
        assert!(
            bad_version.contains("Unsupported HTTP version"),
            "{bad_version}"
        );
        assert!(parse("https://x.test extra junk\n")[0].request.is_err());
    }

    #[test]
    fn query_continuations_join_before_headers_and_keep_source_lines() {
        let text = "### Get\nGET https://x.test/users\n  ?a=b:c\n  &d=1\nAccept: text/plain\nnot a header\n\n?stay=body\n### broken\nGET\n### valid\nPOST https://x.test/ok\n";
        let blocks = parse(text);
        let get = blocks[0].request.as_ref().unwrap_err();
        assert!(
            get.contains("line 6"),
            "header error should cite the source line, got {get}"
        );
        assert_eq!(block_at_cursor(&blocks, 2).unwrap().name, "Get");
        assert!(blocks[1].request.is_err());
        assert!(blocks[2].request.is_ok());

        let ok = parse(
            "GET https://x.test/users\n  ?a=b:c\n# note\n  &d=1\nAccept: text/plain\n\n?stay=body\n",
        );
        let request = ok[0].request.as_ref().unwrap();
        assert_eq!(request.url, "https://x.test/users?a=b:c&d=1");
        assert_eq!(request.headers, [("Accept".into(), "text/plain".into())]);
        assert_eq!(request.body.as_deref(), Some("?stay=body\n"));
        assert_eq!(block_at_cursor(&ok, 1).unwrap().lines.start, 0);
    }

    #[test]
    fn parse_document_extracts_preamble_and_exact_byte_ranges() {
        let text = "# Users API\n@id = 1\n@token = abc\n@id = 2\n\n### List users\nGET {{baseUrl}}/users\n\n### Get user\nGET {{baseUrl}}/users/{{id}}";
        let doc = parse_document(text);
        let preamble = doc.preamble.as_ref().expect("preamble should be captured");
        assert_eq!(preamble.lines, 0..5);
        assert_eq!(
            &text[preamble.bytes.clone()],
            "# Users API\n@id = 1\n@token = abc\n@id = 2\n\n"
        );
        assert_eq!(preamble.variable_names, vec!["id", "token"]);

        assert_eq!(doc.blocks.len(), 2);
        assert!(doc.blocks[0].has_separator);
        assert_eq!(doc.blocks[0].body_start_line, 6);
        assert_eq!(
            &text[doc.blocks[0].bytes.clone()],
            "### List users\nGET {{baseUrl}}/users\n\n"
        );
        assert_eq!(
            &text[doc.blocks[0].body_bytes.clone()],
            "GET {{baseUrl}}/users\n\n"
        );

        assert!(doc.blocks[1].has_separator);
        assert_eq!(doc.blocks[1].body_start_line, 9);
        assert_eq!(
            &text[doc.blocks[1].bytes.clone()],
            "### Get user\nGET {{baseUrl}}/users/{{id}}"
        );
        assert_eq!(
            &text[doc.blocks[1].body_bytes.clone()],
            "GET {{baseUrl}}/users/{{id}}"
        );

        // Byte ranges reconstruct the entire document losslessly.
        let mut reconstructed = String::new();
        reconstructed.push_str(&text[preamble.bytes.clone()]);
        for block in &doc.blocks {
            reconstructed.push_str(&text[block.bytes.clone()]);
        }
        assert_eq!(reconstructed, text);
    }

    #[test]
    fn parse_document_handles_bare_url_crlf_whitespace_and_eof_separator() {
        // Whitespace-only file has no preamble and no blocks.
        let empty = parse_document("   \n\n");
        assert!(empty.preamble.is_none());
        assert!(empty.blocks.is_empty());

        // Bare URL without `###` has `has_separator == false` and `body_bytes == bytes`.
        let bare = "https://example.test/ping";
        let doc = parse_document(bare);
        assert!(doc.preamble.is_none());
        assert_eq!(doc.blocks.len(), 1);
        assert!(!doc.blocks[0].has_separator);
        assert_eq!(doc.blocks[0].body_start_line, 0);
        assert_eq!(doc.blocks[0].bytes, 0..bare.len());
        assert_eq!(doc.blocks[0].body_bytes, 0..bare.len());

        // CRLF file byte ranges round-trip cleanly.
        let crlf = "@a = 1\r\n### One\r\nGET https://a.test\r\n### Two\r\nPOST https://b.test";
        let doc = parse_document(crlf);
        let preamble = doc.preamble.as_ref().unwrap();
        assert_eq!(&crlf[preamble.bytes.clone()], "@a = 1\r\n");
        assert_eq!(
            &crlf[doc.blocks[0].body_bytes.clone()],
            "GET https://a.test\r\n"
        );
        assert_eq!(
            &crlf[doc.blocks[1].body_bytes.clone()],
            "POST https://b.test"
        );

        // Separator at EOF without trailing newline.
        let mut eof_sep = "### Empty".to_owned();
        let doc = parse_document(&eof_sep);
        assert_eq!(doc.blocks.len(), 1);
        assert!(doc.blocks[0].has_separator);
        assert_eq!(doc.blocks[0].body_bytes, eof_sep.len()..eof_sep.len());
        replace_block_body(&mut eof_sep, &doc.blocks[0], "GET https://x.test");
        assert_eq!(eof_sep, "### Empty\nGET https://x.test");
    }

    #[test]
    fn replace_block_body_preserves_neighbor_boundaries_and_eof_newline() {
        let mut source =
            "### First\nGET https://a.test\n\n### Second\nPOST https://b.test".to_owned();
        let doc = parse_document(&source);

        // Replacing first block without trailing newline must still keep `### Second` on its own line.
        replace_block_body(&mut source, &doc.blocks[0], "GET https://a.test/v2");
        assert_eq!(
            source,
            "### First\nGET https://a.test/v2\n### Second\nPOST https://b.test"
        );

        // Replacing last block without trailing newline preserves absence of trailing newline.
        let doc = parse_document(&source);
        replace_block_body(&mut source, &doc.blocks[1], "DELETE https://b.test/1");
        assert_eq!(
            source,
            "### First\nGET https://a.test/v2\n### Second\nDELETE https://b.test/1"
        );

        // Replacing last block with trailing newline preserves it.
        let doc = parse_document(&source);
        replace_block_body(&mut source, &doc.blocks[1], "DELETE https://b.test/1\n");
        assert_eq!(
            source,
            "### First\nGET https://a.test/v2\n### Second\nDELETE https://b.test/1\n"
        );
    }

    #[test]
    fn replace_preamble_keeps_first_separator_on_its_own_line() {
        let mut source = "@id = 1\n\n### Get\nGET https://x.test/{{id}}\n".to_owned();
        let doc = parse_document(&source);
        replace_preamble(&mut source, doc.preamble.as_ref().unwrap(), "@id = 42");
        assert_eq!(source, "@id = 42\n### Get\nGET https://x.test/{{id}}\n");

        // Clearing preamble removes it cleanly without touching the first block.
        let doc = parse_document(&source);
        replace_preamble(&mut source, doc.preamble.as_ref().unwrap(), "");
        assert_eq!(source, "### Get\nGET https://x.test/{{id}}\n");
    }

    #[test]
    fn append_request_handles_empty_plain_and_base_url_files() {
        let mut empty = String::new();
        let idx = append_request(&mut empty, "Health check");
        assert_eq!(idx, 0);
        assert_eq!(empty, "### Health check\nGET https://example.com\n");

        let idx = append_request(&mut empty, "");
        assert_eq!(idx, 1);
        assert_eq!(
            empty,
            "### Health check\nGET https://example.com\n\n### New request\nGET https://example.com\n"
        );

        let mut openapi_style = "### List\nGET {{baseUrl}}/pets".to_owned();
        let idx = append_request(&mut openapi_style, "Create pet");
        assert_eq!(idx, 1);
        assert_eq!(
            openapi_style,
            "### List\nGET {{baseUrl}}/pets\n\n### Create pet\nGET {{baseUrl}}/\n"
        );
    }

    #[test]
    fn parses_name_directives_in_block_preambles_and_isolates_invalid_ones() {
        let text = concat!(
            "### Get token\n",
            "# @name getToken\n",
            "# @namespace ignored-comment\n",
            "POST https://example.test/token\n",
            "# @name ignored-in-headers\n",
            "Accept: application/json\n\n",
            "# @name ignored-in-body\n",
            "### Slash comment name\n",
            "// @name list-users_2\n",
            "GET https://example.test/users\n",
            "### Invalid name\n",
            "# @name bad name\n",
            "GET https://example.test/bad\n",
            "### Duplicate name\n",
            "# @name first\n",
            "# @name second\n",
            "GET https://example.test/dup\n",
            "### Still valid\n",
            "GET https://example.test/ok\n",
        );
        let blocks = parse(text);
        assert_eq!(blocks.len(), 5);
        assert_eq!(blocks[0].request_id.as_deref(), Some("getToken"));
        assert!(blocks[0].request.is_ok());
        assert_eq!(
            blocks[0].request.as_ref().unwrap().body.as_deref(),
            Some("# @name ignored-in-body\n")
        );

        assert_eq!(blocks[1].request_id.as_deref(), Some("list-users_2"));
        assert!(blocks[1].request.is_ok());

        assert_eq!(blocks[2].request_id, None);
        assert!(
            blocks[2]
                .request
                .as_ref()
                .unwrap_err()
                .contains("Invalid @name")
        );

        assert_eq!(blocks[3].request_id, None);
        assert!(
            blocks[3]
                .request
                .as_ref()
                .unwrap_err()
                .contains("duplicate @name")
        );

        assert_eq!(blocks[4].request_id, None);
        assert!(blocks[4].request.is_ok());

        // Works without a `###` separator too.
        let bare = parse("# @name solo\nGET https://example.test\n");
        assert_eq!(bare.len(), 1);
        assert_eq!(bare[0].request_id.as_deref(), Some("solo"));
        assert!(bare[0].request.is_ok());
    }

    #[test]
    fn rename_block_preserves_endings_neighbors_and_adds_missing_separator() {
        // Rename existing `###` block preserving LF and neighboring blocks.
        let mut source =
            "@id = 1\n\n### First\nGET https://a.test\n\n### Second\nPOST https://b.test\n"
                .to_owned();
        let doc = parse_document(&source);
        assert_eq!(explicit_block_title(&source, &doc.blocks[0]), Some("First"));
        assert!(!rename_block(&mut source, &doc.blocks[0], "First"));
        assert!(rename_block(&mut source, &doc.blocks[0], "  List items  "));
        assert_eq!(
            source,
            "@id = 1\n\n### List items\nGET https://a.test\n\n### Second\nPOST https://b.test\n"
        );

        // Strips accidental leading `###` and embedded newlines.
        let doc = parse_document(&source);
        assert!(rename_block(
            &mut source,
            &doc.blocks[1],
            "### Create\nitem"
        ));
        assert_eq!(
            source,
            "@id = 1\n\n### List items\nGET https://a.test\n\n### Create item\nPOST https://b.test\n"
        );

        // Clearing a title leaves a clean `###` separator line.
        let doc = parse_document(&source);
        assert!(rename_block(&mut source, &doc.blocks[0], "   "));
        assert_eq!(
            source,
            "@id = 1\n\n###\nGET https://a.test\n\n### Create item\nPOST https://b.test\n"
        );
        let doc = parse_document(&source);
        assert_eq!(doc.blocks[0].name, UNNAMED_REQUEST);
        assert_eq!(explicit_block_title(&source, &doc.blocks[0]), None);

        // CRLF line endings are preserved.
        let mut crlf = "### Old\r\nGET https://a.test\r\n".to_owned();
        let doc = parse_document(&crlf);
        assert!(rename_block(&mut crlf, &doc.blocks[0], "New"));
        assert_eq!(crlf, "### New\r\nGET https://a.test\r\n");

        // Block without a `###` separator prepends one when given a non-empty title,
        // and does nothing when cleared.
        let mut bare = "GET https://example.test/ping\n".to_owned();
        let doc = parse_document(&bare);
        assert!(!doc.blocks[0].has_separator);
        assert_eq!(explicit_block_title(&bare, &doc.blocks[0]), None);
        assert!(!rename_block(&mut bare, &doc.blocks[0], "  "));
        assert_eq!(bare, "GET https://example.test/ping\n");
        assert!(rename_block(&mut bare, &doc.blocks[0], "Health check"));
        assert_eq!(bare, "### Health check\nGET https://example.test/ping\n");

        // Bare block in a CRLF file prepends `### <title>\r\n`.
        let mut bare_crlf = "GET https://example.test/ping\r\n".to_owned();
        let doc = parse_document(&bare_crlf);
        assert!(rename_block(&mut bare_crlf, &doc.blocks[0], "Ping"));
        assert_eq!(bare_crlf, "### Ping\r\nGET https://example.test/ping\r\n");

        // Separator at EOF without trailing newline stays without trailing newline.
        let mut eof_sep = "### Empty".to_owned();
        let doc = parse_document(&eof_sep);
        assert!(rename_block(&mut eof_sep, &doc.blocks[0], "Draft"));
        assert_eq!(eof_sep, "### Draft");
    }

    #[test]
    fn structured_method_and_url_edits_preserve_comments_version_headers_and_body() {
        let mut source = concat!(
            "### Search\n",
            "# @name searchUsers\n",
            "# leading comment\n",
            "GET https://example.test/users HTTP/1.1\n",
            "  ?role=admin\n",
            "  # optional comment\n",
            "  &active=true\n",
            "Accept: application/json\n",
            "\n",
            "{\"q\":\"x\"}\n",
        )
        .to_owned();

        let doc = parse_document(&source);
        assert!(set_request_method(&mut source, &doc.blocks[0], "post"));
        assert!(source.contains("POST https://example.test/users HTTP/1.1\n"));
        assert!(source.contains("# @name searchUsers\n"));
        assert!(source.contains("# leading comment\n"));

        // Editing URL folds active query continuations while keeping comments, version, headers, and body.
        let doc = parse_document(&source);
        assert_eq!(
            doc.blocks[0].request.as_ref().unwrap().url,
            "https://example.test/users?role=admin&active=true"
        );
        assert!(set_request_url(
            &mut source,
            &doc.blocks[0],
            "https://example.test/v2/users?role=owner"
        ));
        assert_eq!(
            source,
            concat!(
                "### Search\n",
                "# @name searchUsers\n",
                "# leading comment\n",
                "POST https://example.test/v2/users?role=owner HTTP/1.1\n",
                "  # optional comment\n",
                "Accept: application/json\n",
                "\n",
                "{\"q\":\"x\"}\n",
            )
        );

        // Rejects empty or whitespace-containing URLs without mutating.
        let doc = parse_document(&source);
        let before = source.clone();
        assert!(!set_request_url(&mut source, &doc.blocks[0], "   "));
        assert!(!set_request_url(
            &mut source,
            &doc.blocks[0],
            "https://a.test bad"
        ));
        assert_eq!(source, before);

        // Bare URL (implicit GET) prepends explicit method when changed from GET.
        let mut bare = "https://example.test/ping\n".to_owned();
        let doc = parse_document(&bare);
        assert!(!set_request_method(&mut bare, &doc.blocks[0], "GET"));
        assert!(set_request_method(&mut bare, &doc.blocks[0], "HEAD"));
        assert_eq!(bare, "HEAD https://example.test/ping\n");
    }

    #[test]
    fn structured_header_add_edit_and_remove_preserve_neighbors_comments_and_crlf() {
        let mut source = concat!(
            "### First\n",
            "GET https://a.test\n",
            "\n",
            "### Second\n",
            "POST https://b.test\n",
            "# header note\n",
            "Accept: text/plain\n",
            "\n",
            "{\"ok\":true}\n",
        )
        .to_owned();

        // Add first header to a bodyless block before a blank line and following `###`.
        let doc = parse_document(&source);
        assert!(add_request_header(
            &mut source,
            &doc.blocks[0],
            "X-Trace",
            "abc"
        ));
        assert_eq!(
            source,
            concat!(
                "### First\n",
                "GET https://a.test\n",
                "X-Trace: abc\n",
                "\n",
                "### Second\n",
                "POST https://b.test\n",
                "# header note\n",
                "Accept: text/plain\n",
                "\n",
                "{\"ok\":true}\n",
            )
        );

        // Add header to block with existing header + body, then edit and remove headers.
        let doc = parse_document(&source);
        assert!(add_request_header(
            &mut source,
            &doc.blocks[1],
            "Content-Type",
            "application/json"
        ));
        let doc = parse_document(&source);
        assert!(set_request_header(
            &mut source,
            &doc.blocks[1],
            0,
            "Accept",
            "application/json"
        ));
        let doc = parse_document(&source);
        assert!(remove_request_header(&mut source, &doc.blocks[1], 1));
        assert_eq!(
            source,
            concat!(
                "### First\n",
                "GET https://a.test\n",
                "X-Trace: abc\n",
                "\n",
                "### Second\n",
                "POST https://b.test\n",
                "# header note\n",
                "Accept: application/json\n",
                "\n",
                "{\"ok\":true}\n",
            )
        );

        // CRLF + EOF without trailing newline.
        let mut crlf = "### One\r\nGET https://a.test".to_owned();
        let doc = parse_document(&crlf);
        assert!(add_request_header(&mut crlf, &doc.blocks[0], "X-A", "1"));
        assert_eq!(crlf, "### One\r\nGET https://a.test\r\nX-A: 1");
    }

    #[test]
    fn structured_body_add_edit_and_clear_preserve_boundaries_and_editable_slice() {
        let mut source =
            "### First\nPOST https://a.test\n\n### Second\nGET https://b.test".to_owned();

        // Add body to block followed by another `###` block.
        let doc = parse_document(&source);
        assert_eq!(editable_request_body(&source, &doc.blocks[0]), None);
        assert!(set_request_body(&mut source, &doc.blocks[0], "{\"a\":1}"));
        assert_eq!(
            source,
            "### First\nPOST https://a.test\n\n{\"a\":1}\n### Second\nGET https://b.test"
        );
        let doc = parse_document(&source);
        assert_eq!(
            editable_request_body(&source, &doc.blocks[0]),
            Some(("{\"a\":1}", true))
        );

        // Update existing body in block 0.
        assert!(set_request_body(&mut source, &doc.blocks[0], "{\"a\":2}\n"));
        assert_eq!(
            source,
            "### First\nPOST https://a.test\n\n{\"a\":2}\n### Second\nGET https://b.test"
        );

        // Clear body in block 0 keeps `### Second` cleanly separated.
        let doc = parse_document(&source);
        assert!(set_request_body(&mut source, &doc.blocks[0], ""));
        assert_eq!(
            source,
            "### First\nPOST https://a.test\n\n### Second\nGET https://b.test"
        );

        // Add body to EOF block without trailing newline, then clear it back cleanly.
        let doc = parse_document(&source);
        assert!(set_request_body(&mut source, &doc.blocks[1], "hello"));
        assert_eq!(
            source,
            "### First\nPOST https://a.test\n\n### Second\nGET https://b.test\n\nhello"
        );
        let doc = parse_document(&source);
        assert_eq!(
            editable_request_body(&source, &doc.blocks[1]),
            Some(("hello", false))
        );
        assert!(set_request_body(&mut source, &doc.blocks[1], ""));
        assert_eq!(
            source,
            "### First\nPOST https://a.test\n\n### Second\nGET https://b.test\n"
        );
    }

    #[test]
    fn structured_edits_guard_bare_url_prefixes_and_eof_separator() {
        // Editing a bare-URL block to a template URL prepends `GET ` so it stays parseable.
        let mut bare = "https://example.test/users\n".to_owned();
        let doc = parse_document(&bare);
        assert!(set_request_url(
            &mut bare,
            &doc.blocks[0],
            "{{baseUrl}}/users"
        ));
        assert_eq!(bare, "GET {{baseUrl}}/users\n");
        let reparsed = parse_document(&bare);
        let req = reparsed.blocks[0].request.as_ref().unwrap();
        assert_eq!(req.method, "GET");
        assert_eq!(req.url, "{{baseUrl}}/users");

        // Invalid method and header prefixes are rejected rather than corrupting syntax.
        for bad_method in [
            "###",
            "#comment",
            "//comment",
            "@var",
            "https://example.test",
        ] {
            assert!(!set_request_method(
                &mut bare,
                &reparsed.blocks[0],
                bad_method
            ));
        }
        for bad_header in ["#comment", "//comment", "?query", "&query", "###"] {
            assert!(!add_request_header(
                &mut bare,
                &reparsed.blocks[0],
                bad_header,
                "v"
            ));
        }

        // Setting a body on a block ending with a whitespace-only separator line inserts EOL.
        let mut trailing_ws = "POST https://a.test\n  ".to_owned();
        let doc = parse_document(&trailing_ws);
        assert!(set_request_body(
            &mut trailing_ws,
            &doc.blocks[0],
            "{\"a\":1}"
        ));
        let reparsed = parse_document(&trailing_ws);
        let req = reparsed.blocks[0].request.as_ref().unwrap();
        assert_eq!(req.body.as_deref(), Some("{\"a\":1}"));
    }
}
