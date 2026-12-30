use super::{
    HttpBlockFormat, Preamble, Request, RequestBlock, parse_document, trim_trailing_body_whitespace,
};
use std::ops::Range;

/// A single byte-range patch into a `.http` document source string.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TextEdit {
    range: Range<usize>,
    replacement: String,
}

impl TextEdit {
    fn new(range: Range<usize>, replacement: impl Into<String>) -> Self {
        Self {
            range,
            replacement: replacement.into(),
        }
    }

    fn apply(&self, source: &mut String) {
        source.replace_range(self.range.clone(), &self.replacement);
    }
}

/// Apply non-overlapping text edits in reverse byte order so earlier ranges stay valid.
fn apply_edits(source: &mut String, edits: &[TextEdit]) {
    let mut ordered: Vec<&TextEdit> = edits.iter().collect();
    ordered.sort_by(|a, b| {
        b.range
            .start
            .cmp(&a.range.start)
            .then_with(|| b.range.end.cmp(&a.range.end))
    });
    for edit in ordered {
        edit.apply(source);
    }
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

/// Compute a [`TextEdit`] to rename a request block's `###` heading in place.
/// Returns `None` if no change is needed.
fn rename_block_edit(source: &str, block: &RequestBlock, new_name: &str) -> Option<TextEdit> {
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
            return None;
        }
        Some(TextEdit::new(sep_range, replacement))
    } else {
        if title.is_empty() {
            return None;
        }
        let line_ending = detect_eol(source);
        let prefix = format!("### {title}{line_ending}");
        Some(TextEdit::new(block.bytes.start..block.bytes.start, prefix))
    }
}

/// Rename a request block's `###` heading in place, preserving line endings, body,
/// and neighbouring block boundaries. When `block.has_separator` is `false`, a
/// `### <title>` separator line is prepended if `new_name` is non-empty.
/// Returns `true` if `source` was modified.
pub fn rename_block(source: &mut String, block: &RequestBlock, new_name: &str) -> bool {
    let Some(edit) = rename_block_edit(source, block, new_name) else {
        return false;
    };
    edit.apply(source);
    true
}

fn sanitize_block_title(raw: &str) -> String {
    let trimmed = super::sanitize_single_line(raw);
    let stripped = match trimmed.strip_prefix("###") {
        Some(rest) if rest.is_empty() || rest.starts_with(char::is_whitespace) => rest.trim(),
        _ => trimmed.as_str(),
    };
    stripped.to_owned()
}

/// Compute a [`TextEdit`] replacing the editable body slice of `block` inside `source`.
fn replace_block_body_edit(source: &str, block: &RequestBlock, new_body: &str) -> TextEdit {
    let has_following = block.body_bytes.end < source.len();
    let needs_leading_newline = block.has_separator
        && !source[..block.body_bytes.start].ends_with('\n')
        && !new_body.is_empty();
    let needs_trailing_newline = has_following && !new_body.is_empty() && !new_body.ends_with('\n');
    if !needs_leading_newline && !needs_trailing_newline {
        return TextEdit::new(block.body_bytes.clone(), new_body);
    }
    let eol = detect_eol(source);
    let mut replacement = String::with_capacity(
        new_body.len()
            + if needs_leading_newline { eol.len() } else { 0 }
            + if needs_trailing_newline { eol.len() } else { 0 },
    );
    if needs_leading_newline {
        replacement.push_str(eol);
    }
    replacement.push_str(new_body);
    if needs_trailing_newline {
        replacement.push_str(eol);
    }
    TextEdit::new(block.body_bytes.clone(), replacement)
}

/// Replace the editable body slice of `block` inside `source`, preserving neighbouring
/// `###` block boundaries and EOF trailing-newline fidelity.
pub fn replace_block_body(source: &mut String, block: &RequestBlock, new_body: &str) {
    replace_block_body_edit(source, block, new_body).apply(source);
}

/// Validate an edited request URL draft before writing it back into `.http` source.
pub fn validate_request_url(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Some("URL cannot be empty")
    } else if trimmed.chars().any(char::is_whitespace) {
        Some("URL cannot contain spaces")
    } else {
        None
    }
}

/// Validate an edited HTTP header name before writing it back into `.http` source.
pub fn validate_header_name(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Some("Header name cannot be empty")
    } else if trimmed.contains(':') {
        Some("Header name cannot contain ':'")
    } else if trimmed.starts_with('#') || trimmed.starts_with("//") {
        Some("Header name cannot start with '#' or '//'")
    } else if trimmed.starts_with(['?', '&']) {
        Some("Header name cannot start with '?' or '&'")
    } else if trimmed.chars().any(char::is_control) || has_whitespace_outside_placeholders(trimmed)
    {
        Some("Header name cannot contain whitespace or control characters")
    } else {
        None
    }
}

fn has_whitespace_outside_placeholders(text: &str) -> bool {
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        if rest[..start].chars().any(char::is_whitespace) {
            return true;
        }
        let after_open = &rest[start + 2..];
        let Some(end) = after_open.find("}}") else {
            return rest[start..].chars().any(char::is_whitespace);
        };
        rest = &after_open[end + 2..];
    }
    rest.chars().any(char::is_whitespace)
}

fn detect_eol(source: &str) -> &'static str {
    if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

pub(super) fn token_ranges(line: &str, base_offset: usize) -> Vec<(Range<usize>, &str)> {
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

/// Return the editable inline body text slice for a valid request block. Trailing blank
/// lines and the final line terminator before a following `###` block (or EOF) are not
/// part of the body.
pub fn editable_request_body<'a>(source: &'a str, block: &RequestBlock) -> Option<&'a str> {
    let layout = block.layout.as_ref()?;
    let range = layout.body_bytes.as_ref()?;
    source.get(range.clone())
}

/// Compute a [`TextEdit`] updating the HTTP method of a valid request block in place.
fn set_request_method_edit(
    source: &str,
    block: &RequestBlock,
    new_method: &str,
) -> Option<TextEdit> {
    let trimmed = new_method.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_whitespace)
        || trimmed.starts_with('#')
        || trimmed.starts_with("//")
        || trimmed.starts_with('@')
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
    {
        return None;
    }
    let normalized = super::normalize_method(trimmed);
    let layout = block.layout.as_ref()?;
    if let Some(range) = &layout.method_range {
        if source.get(range.clone())? == normalized {
            return None;
        }
        Some(TextEdit::new(range.clone(), normalized))
    } else {
        if normalized == "GET" {
            return None;
        }
        Some(TextEdit::new(
            layout.url_range.start..layout.url_range.start,
            format!("{normalized} "),
        ))
    }
}

/// Add a `# @name <id>` line right above the request line of a valid block that has no name yet.
/// Returns `true` if `source` changed.
pub fn add_request_id(source: &mut String, block: &RequestBlock, id: &str) -> bool {
    let Some(layout) = &block.layout else {
        return false;
    };
    if block.request_id.is_some() || !crate::response_ref::is_valid_request_id(id) {
        return false;
    }
    let request =
        (layout.method_range.as_ref()).map_or(layout.url_range.start, |range| range.start);
    let line_start = source[..request].rfind('\n').map_or(0, |at| at + 1);
    let line_ending = match source[line_start..].split_once('\n') {
        Some((line, _)) if line.ends_with('\r') => "\r\n",
        _ => "\n",
    };
    source.insert_str(line_start, &format!("# @name {id}{line_ending}"));
    true
}

/// Set the `# @name` of a valid block, adding the line if it has none. Returns `true` if
/// `source` changed.
pub fn set_request_id(source: &mut String, block: &RequestBlock, id: &str) -> bool {
    let Some(old) = &block.request_id else {
        return add_request_id(source, block, id);
    };
    if old == id || !crate::response_ref::is_valid_request_id(id) {
        return false;
    }
    let mut line_start = block.body_bytes.start;
    for line in source[block.body_bytes.clone()].split_inclusive('\n') {
        if let Some(Ok(found)) = super::parse_name_directive(line) {
            // The id is the last thing on its line.
            let end = line_start + line.trim_end().len();
            let range = end - found.len()..end;
            source.replace_range(range, id);
            return true;
        }
        line_start += line.len();
    }
    false
}

/// Update the HTTP method of a valid request block in place, preserving URL, HTTP version,
/// comments, headers, body, and line endings. Returns `true` if `source` changed.
pub fn set_request_method(source: &mut String, block: &RequestBlock, new_method: &str) -> bool {
    let Some(edit) = set_request_method_edit(source, block, new_method) else {
        return false;
    };
    edit.apply(source);
    true
}

/// Compute [`TextEdit`]s updating the URL of a valid request block in place, folding any
/// active `?`/`&` query continuation lines.
fn set_request_url_edits(
    source: &str,
    block: &RequestBlock,
    new_url: &str,
) -> Option<Vec<TextEdit>> {
    let trimmed = new_url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let layout = block.layout.as_ref()?;
    if layout.query_continuations.is_empty() && source.get(layout.url_range.clone())? == trimmed {
        return None;
    }
    let mut edits = Vec::with_capacity(1 + layout.query_continuations.len());
    for range in &layout.query_continuations {
        edits.push(TextEdit::new(range.clone(), ""));
    }
    let replacement = if layout.method_range.is_none()
        && !(trimmed.starts_with("http://") || trimmed.starts_with("https://"))
    {
        format!("GET {trimmed}")
    } else {
        trimmed.to_owned()
    };
    edits.push(TextEdit::new(layout.url_range.clone(), replacement));
    Some(edits)
}

/// Update the URL of a valid request block in place, folding any active `?`/`&` query
/// continuation lines while preserving comments, HTTP version, headers, and body.
/// Returns `true` if `source` changed.
pub fn set_request_url(source: &mut String, block: &RequestBlock, new_url: &str) -> bool {
    let Some(edits) = set_request_url_edits(source, block, new_url) else {
        return false;
    };
    apply_edits(source, &edits);
    true
}

/// Compute a [`TextEdit`] updating header `header_index` of a valid request block in place.
fn set_request_header_edit(
    source: &str,
    block: &RequestBlock,
    header_index: usize,
    new_name: &str,
    new_value: &str,
) -> Option<TextEdit> {
    let name = super::sanitize_single_line(new_name);
    if validate_header_name(&name).is_some() {
        return None;
    }
    let value = super::sanitize_single_line(new_value);
    let layout = block.layout.as_ref()?;
    let header = layout.headers.get(header_index)?;
    let replacement = super::format_header_line(&name, &value);
    if source.get(header.content_bytes.clone())? == replacement {
        return None;
    }
    Some(TextEdit::new(header.content_bytes.clone(), replacement))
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
    let Some(edit) = set_request_header_edit(source, block, header_index, new_name, new_value)
    else {
        return false;
    };
    edit.apply(source);
    true
}

/// Compute a [`TextEdit`] appending a new header line to a valid request block.
fn add_request_header_edit(
    source: &str,
    block: &RequestBlock,
    name: &str,
    value: &str,
) -> Option<TextEdit> {
    let name = super::sanitize_single_line(name);
    if validate_header_name(&name).is_some() {
        return None;
    }
    let value = super::sanitize_single_line(value);
    let layout = block.layout.as_ref()?;
    let eol = detect_eol(source);
    let offset = layout.header_insert_offset;
    let has_prev_nl = offset == 0 || source[..offset].ends_with('\n');
    let line = super::format_header_line(&name, &value);
    let mut insertion = String::new();
    if !has_prev_nl {
        insertion.push_str(eol);
    }
    insertion.push_str(&line);
    if offset < source.len() || has_prev_nl {
        insertion.push_str(eol);
    }
    Some(TextEdit::new(offset..offset, insertion))
}

/// Append a new header line to a valid request block before any body or following `###` block.
/// Returns `true` if `source` changed.
pub fn add_request_header(
    source: &mut String,
    block: &RequestBlock,
    name: &str,
    value: &str,
) -> bool {
    let Some(edit) = add_request_header_edit(source, block, name, value) else {
        return false;
    };
    edit.apply(source);
    true
}

/// Compute a [`TextEdit`] removing header `header_index` from a valid request block.
fn remove_request_header_edit(block: &RequestBlock, header_index: usize) -> Option<TextEdit> {
    let layout = block.layout.as_ref()?;
    let header = layout.headers.get(header_index)?;
    Some(TextEdit::new(header.line_bytes.clone(), ""))
}

/// Remove header `header_index` from a valid request block in place.
/// Returns `true` if `source` changed.
pub fn remove_request_header(
    source: &mut String,
    block: &RequestBlock,
    header_index: usize,
) -> bool {
    let Some(edit) = remove_request_header_edit(block, header_index) else {
        return false;
    };
    edit.apply(source);
    true
}

/// Compute a [`TextEdit`] replacing, adding, or clearing the literal request body of a valid
/// request block in place.
fn set_request_body_edit(source: &str, block: &RequestBlock, new_body: &str) -> Option<TextEdit> {
    let layout = block.layout.as_ref()?;
    let eol = detect_eol(source);
    let has_following = block.body_bytes.end < source.len();

    let new_body = trim_trailing_body_whitespace(new_body);

    if new_body.is_empty() {
        let body_range = layout.body_bytes.as_ref()?;
        // Remove the body together with any trailing blank lines up to the block end so a
        // following `###` stays cleanly separated by the original blank separator line.
        let remove_range = if has_following {
            body_range.start..block.body_bytes.end
        } else if let Some(sep_range) = &layout.body_separator {
            sep_range.start..block.body_bytes.end
        } else {
            body_range.start..block.body_bytes.end
        };
        return Some(TextEdit::new(remove_range, ""));
    }

    // The final line terminator and any blank lines after the body stay outside
    // `body_bytes`, so replacing it never disturbs block boundaries.
    if let Some(body_range) = &layout.body_bytes {
        if source.get(body_range.clone())? == new_body {
            return None;
        }
        return Some(TextEdit::new(body_range.clone(), new_body));
    }

    let needs_trailing_nl = has_following;

    if let Some(sep_range) = &layout.body_separator {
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
        return Some(TextEdit::new(sep_range.end..sep_range.end, insertion));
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
    Some(TextEdit::new(offset..offset, insertion))
}

/// Replace, add, or clear the literal request body of a valid request block in place,
/// preserving headers, comments, line endings, and neighbouring `###` block boundaries.
/// Returns `true` if `source` changed.
pub fn set_request_body(source: &mut String, block: &RequestBlock, new_body: &str) -> bool {
    let Some(edit) = set_request_body_edit(source, block, new_body) else {
        return false;
    };
    edit.apply(source);
    true
}

/// Compute a [`TextEdit`] replacing the leading preamble slice inside `source`.
fn replace_preamble_edit(source: &str, preamble: &Preamble, new_preamble: &str) -> TextEdit {
    let has_following = preamble.bytes.end < source.len();
    let needs_trailing_newline =
        has_following && !new_preamble.is_empty() && !new_preamble.ends_with('\n');
    if !needs_trailing_newline {
        return TextEdit::new(preamble.bytes.clone(), new_preamble);
    }
    let eol = detect_eol(source);
    let mut replacement = String::with_capacity(new_preamble.len() + eol.len());
    replacement.push_str(new_preamble);
    replacement.push_str(eol);
    TextEdit::new(preamble.bytes.clone(), replacement)
}

/// Replace the leading preamble slice inside `source`, keeping a following `###`
/// separator on its own line.
pub fn replace_preamble(source: &mut String, preamble: &Preamble, new_preamble: &str) {
    replace_preamble_edit(source, preamble, new_preamble).apply(source);
}

/// Compute a [`TextEdit`] appending a formatted [`Request`] block at the end of `source`.
fn append_http_block_edit(source: &str, request: &Request, fmt: &HttpBlockFormat<'_>) -> TextEdit {
    let eol = detect_eol(source);
    let mut prefix = String::new();
    if !source.is_empty() {
        if !source.ends_with('\n') {
            prefix.push_str(eol);
        }
        if !(source.ends_with("\n\n") || source.ends_with("\r\n\r\n")) {
            prefix.push_str(eol);
        }
    }
    // Always emit a `###` separator when appending to a non-empty document so a
    // title-less block cannot merge into the preceding request's body.
    let title = match fmt.title {
        Some(t) => Some(t),
        None if !source.is_empty() => Some(""),
        None => None,
    };
    let block = request.format_http_block(&HttpBlockFormat { title, eol, ..*fmt });
    prefix.push_str(&block);
    TextEdit::new(source.len()..source.len(), prefix)
}

/// Append a formatted [`Request`] block at the end of `source`, preserving line endings
/// and blank-line separation, and return its zero-based block index.
pub fn append_http_block(
    source: &mut String,
    request: &Request,
    fmt: &HttpBlockFormat<'_>,
) -> usize {
    append_http_block_edit(source, request, fmt).apply(source);
    parse_document(source).blocks.len().saturating_sub(1)
}

/// Append a new `### <name>` request block at the end of `source` and return its
/// zero-based block index.
pub fn append_request(source: &mut String, name: &str) -> usize {
    let sanitized = sanitize_block_title(name);
    let heading = if sanitized.is_empty() {
        "New request"
    } else {
        sanitized.as_str()
    };
    let starter_url = if source.contains("{{baseUrl}}") || source.contains("@baseUrl") {
        "{{baseUrl}}/"
    } else {
        "https://example.com"
    };
    let request = Request {
        method: "GET".into(),
        url: starter_url.into(),
        version: None,
        headers: Vec::new(),
        body: None,
    };
    append_http_block(
        source,
        &request,
        &HttpBlockFormat {
            title: Some(heading),
            ..HttpBlockFormat::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_name_validation_rejects_whitespace_and_control_chars() {
        assert!(validate_header_name("X-Custom-Header").is_none());
        assert!(validate_header_name("X-{{env}}-Key").is_none());
        assert!(validate_header_name("X-{{ env }}-Key").is_none());
        assert!(validate_header_name("{{ token }}").is_none());
        assert!(validate_header_name("X-Foo X-Bar").is_some());
        assert!(validate_header_name("X-Foo\tBar").is_some());
        assert!(validate_header_name("X-Foo\nX-Bar").is_some());
        assert!(validate_header_name("X-Foo\rX-Bar").is_some());
        assert!(validate_header_name("X-Foo\0Bar").is_some());
        assert!(validate_header_name("X-{{\nenv}}-Key").is_some());

        let mut source = "GET https://example.com\nX-One: 1\n".to_owned();
        let doc = parse_document(&source);
        assert!(!set_request_header(
            &mut source,
            &doc.blocks[0],
            0,
            "X-Foo\nX-Bar",
            "2"
        ));
        assert!(!set_request_header(
            &mut source,
            &doc.blocks[0],
            0,
            "X-Foo Bar",
            "2"
        ));
        assert!(!add_request_header(
            &mut source,
            &doc.blocks[0],
            "X-Foo\nX-Bar",
            "2"
        ));
        assert_eq!(source, "GET https://example.com\nX-One: 1\n");

        assert!(set_request_header(
            &mut source,
            &doc.blocks[0],
            0,
            "X-{{ env }}-Key",
            "2"
        ));
        assert_eq!(source, "GET https://example.com\nX-{{ env }}-Key: 2\n");
    }

    #[test]
    fn append_http_block_without_title_separates_from_previous_request() {
        let mut source = "GET https://example.test/one\n".to_owned();
        let req = Request {
            method: "POST".into(),
            url: "https://example.test/two".into(),
            version: None,
            headers: Vec::new(),
            body: None,
        };
        let idx = append_http_block(&mut source, &req, &HttpBlockFormat::default());
        assert_eq!(idx, 1);
        assert_eq!(
            source,
            "GET https://example.test/one\n\n###\nPOST https://example.test/two\n"
        );
        let doc = parse_document(&source);
        assert_eq!(doc.blocks.len(), 2);
        assert_eq!(
            doc.blocks[0].request.as_ref().unwrap().url,
            "https://example.test/one"
        );
        assert_eq!(
            doc.blocks[1].request.as_ref().unwrap().url,
            "https://example.test/two"
        );

        let mut empty = String::new();
        let first_idx = append_http_block(&mut empty, &req, &HttpBlockFormat::default());
        assert_eq!(first_idx, 0);
        assert_eq!(empty, "POST https://example.test/two\n");
    }
}
