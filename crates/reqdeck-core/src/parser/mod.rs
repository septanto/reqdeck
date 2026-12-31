mod edit;
mod format;
mod parse;

pub use edit::{
    add_request_header, add_request_id, append_http_block, append_request, editable_request_body,
    explicit_block_title, remove_request_header, rename_block, replace_block_body,
    replace_preamble, set_request_body, set_request_header, set_request_id, set_request_method,
    set_request_url, validate_header_name, validate_request_url,
};
pub use format::HttpBlockFormat;
pub(crate) use parse::{HttpBlockScanner, HttpLineKind, MultipartLineRole, scan_http_lines};
pub use parse::{parse, parse_document, parse_name_directive, trim_trailing_body_whitespace};

use crate::code_editor::LineIndex;
use std::{ops::Range, path::PathBuf};

pub const UNNAMED_REQUEST: &str = "Unnamed request";

/// Standard HTTP methods shown in request pickers.
pub const STANDARD_METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

/// Whether `method` typically carries a request body (`POST`, `PUT`, or `PATCH`).
pub fn is_write_method(method: &str) -> bool {
    method.eq_ignore_ascii_case("POST")
        || method.eq_ignore_ascii_case("PUT")
        || method.eq_ignore_ascii_case("PATCH")
}

pub(super) fn sanitize_single_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ").trim().to_owned()
}

pub(crate) fn normalize_method(raw: &str) -> String {
    if parse::KNOWN_METHODS
        .iter()
        .any(|method| method.eq_ignore_ascii_case(raw))
    {
        raw.to_ascii_uppercase()
    } else {
        raw.to_owned()
    }
}

pub(super) fn format_header_line(name: &str, value: &str) -> String {
    if value.is_empty() {
        format!("{name}:")
    } else {
        format!("{name}: {value}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub version: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeaderSpan {
    /// Byte range of the full header line including its trailing newline (if any).
    pub line_bytes: Range<usize>,
    /// Byte range of the header line excluding trailing `\r`/`\n`.
    pub content_bytes: Range<usize>,
}

/// Byte spans recorded during parsing for O(1) structured card display and lossless edits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockLayout {
    pub method_range: Option<Range<usize>>,
    pub url_range: Range<usize>,
    pub query_continuations: Vec<Range<usize>>,
    pub headers: Vec<HeaderSpan>,
    pub header_insert_offset: usize,
    pub body_separator: Option<Range<usize>>,
    pub body_bytes: Option<Range<usize>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preamble {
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
    /// Pre-parsed layout spans when `request` is `Ok`, eliminating redundant block reparsing.
    pub layout: Option<BlockLayout>,
}

impl RequestBlock {
    /// Return `(Some(method), Some(url))` when the request parsed cleanly, or `(None, None)`.
    pub fn method_and_url(&self) -> (Option<&str>, Option<&str>) {
        match &self.request {
            Ok(req) => (Some(req.method.as_str()), Some(req.url.as_str())),
            Err(_) => (None, None),
        }
    }

    /// Byte offset where Raw mode jumps should place the caret for this block:
    /// the start of the request line (`METHOD URL`), falling back to `body_bytes.start`
    /// when the body has non-whitespace content or `bytes.start` for empty blocks.
    pub fn navigation_byte(&self, source: &str) -> usize {
        self.layout
            .as_ref()
            .map(|layout| {
                layout
                    .method_range
                    .as_ref()
                    .map_or(layout.url_range.start, |r| r.start)
            })
            .unwrap_or_else(|| {
                if source
                    .get(self.body_bytes.clone())
                    .is_some_and(|body| !body.trim().is_empty())
                {
                    self.body_bytes.start
                } else {
                    self.bytes.start
                }
            })
    }

    /// Whether this request block matches a case-insensitive substring filter across its
    /// title, `@name` identifier, HTTP method, or URL.
    pub fn matches_filter(&self, filter: &str) -> bool {
        let query = filter.trim();
        if query.is_empty() {
            return true;
        }
        if crate::contains_ascii_case_insensitive(&self.name, query) {
            return true;
        }
        if self
            .request_id
            .as_deref()
            .is_some_and(|id| crate::contains_ascii_case_insensitive(id, query))
        {
            return true;
        }
        if let Ok(req) = &self.request
            && (crate::contains_ascii_case_insensitive(&req.method, query)
                || crate::contains_ascii_case_insensitive(&req.url, query))
        {
            return true;
        }
        false
    }
}

/// Identifying snapshot of a request block inside a workspace `.http` file, used by
/// Quick Finder jumps and persisted last-request restoration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestTarget {
    pub path: PathBuf,
    pub block_index: usize,
    pub line: usize,
    pub name: String,
    pub request_id: Option<String>,
    pub method: Option<String>,
    pub url: Option<String>,
}

/// Request block targeted by Raw mode's `Send` action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawTarget {
    pub index: usize,
    /// Whether the cursor is inside this request, as opposed to it merely being the nearest.
    pub at_cursor: bool,
}

/// Return the request block under `line`, or the nearest block when `line` sits outside all blocks.
pub fn raw_target(doc: &Document, line: usize) -> Option<RawTarget> {
    if let Some(index) = doc.blocks.iter().position(|b| b.lines.contains(&line)) {
        return Some(RawTarget {
            index,
            at_cursor: true,
        });
    }
    let next = doc.blocks.iter().position(|b| b.lines.start > line);
    next.or_else(|| doc.blocks.len().checked_sub(1))
        .map(|index| RawTarget {
            index,
            at_cursor: false,
        })
}

/// Previous and next request block indices relative to 0-based `line` in Raw mode.
///
/// Does not wrap around at document ends:
/// - Inside block `i`: `(i.checked_sub(1), (i + 1 < len).then_some(i + 1))`.
/// - Before the first block (preamble): `(None, Some(0))`.
/// - After the last block: `(Some(len - 1), None)`.
pub fn raw_navigation_targets(doc: &Document, line: usize) -> (Option<usize>, Option<usize>) {
    let prev = doc.blocks.iter().rposition(|b| b.lines.end <= line);
    let next = doc.blocks.iter().position(|b| b.lines.start > line);
    (prev, next)
}

/// Logical lines of `block`, trimming trailing blank separator lines after the block.
pub fn block_content_lines(
    text: &str,
    line_index: &LineIndex,
    block: &RequestBlock,
) -> Range<usize> {
    let start = block.lines.start;
    let mut end = block.lines.end.min(line_index.line_count());
    while end > start + 1
        && text[line_index.line_content_range(text, end - 1)]
            .trim()
            .is_empty()
    {
        end -= 1;
    }
    start..end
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_request_ids_keep_the_rest_of_their_line() {
        let mut text =
            "### One\n# @namespace x\n//  @name   old  \r\nGET https://a.test\n\n# @name body\n"
                .to_owned();
        let block = &parse(&text)[0];
        assert!(!set_request_id(&mut text, block, "old"));
        assert!(!set_request_id(&mut text, block, "not valid"));
        assert!(set_request_id(&mut text, block, "new_id"));
        assert_eq!(
            text,
            "### One\n# @namespace x\n//  @name   new_id  \r\nGET https://a.test\n\n# @name body\n"
        );
        let mut unnamed = "GET https://a.test".to_owned();
        let block = &parse(&unnamed)[0];
        assert!(set_request_id(&mut unnamed, block, "a"));
        assert_eq!(unnamed, "# @name a\nGET https://a.test");
    }

    #[test]
    fn added_request_ids_belong_to_their_block() {
        for source in [
            "GET https://a.test\n",
            "@v = 1\n\nhttps://a.test",
            "### One\n# note\n@v = 1\n\nPOST https://a.test\r\nA: b\r\n\r\nbody\r\n\r\n### Two\nGET https://b.test\n",
        ] {
            let mut text = source.to_owned();
            for index in 0..parse(source).len() {
                let id = format!("id{index}");
                let block = &parse(&text)[index];
                assert!(!add_request_id(&mut text, block, "not valid"));
                assert!(add_request_id(&mut text, block, &id));
                let blocks = parse(&text);
                assert_eq!(blocks[index].request_id, Some(id.clone()), "{text}");
                assert!(blocks[index].request.is_ok());
                assert!(!add_request_id(&mut text, &blocks[index], "again"));
            }
            let without: String = text
                .split_inclusive('\n')
                .filter(|line| !line.starts_with("# @name"))
                .collect();
            assert_eq!(without, source);
        }
    }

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
            Some("# literal body\n// also literal")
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
            get.contains("Line 6") && !get.contains("Line 1"),
            "header error should cite only the offending source line, got {get}"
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
        assert_eq!(request.body.as_deref(), Some("?stay=body"));
        assert_eq!(block_at_cursor(&ok, 1).unwrap().lines.start, 0);
    }

    #[test]
    fn parse_document_extracts_preamble_and_exact_byte_ranges() {
        let text = "# Users API\n@id = 1\n@token = abc\n@id = 2\n\n### List users\nGET {{baseUrl}}/users\n\n### Get user\nGET {{baseUrl}}/users/{{id}}";
        let doc = parse_document(text);
        let preamble = doc.preamble.as_ref().expect("preamble should be captured");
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
            Some("# @name ignored-in-body")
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
            Some("{\"a\":1}")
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
            Some("hello")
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

    #[test]
    fn block_layout_records_spans_and_query_continuations() {
        let source = "### Search\n@limit = 20\nGET https://api.test/items\n  ?q=rust\n  # &limit={{limit}}\nAccept: application/json\n\n{\"ok\":true}\n";
        let doc = parse_document(source);
        let block = &doc.blocks[0];
        let layout = block.layout.as_ref().expect("valid layout");
        assert_eq!(&source[layout.method_range.clone().unwrap()], "GET");
        assert_eq!(&source[layout.url_range.clone()], "https://api.test/items");
        assert_eq!(layout.query_continuations.len(), 1);
        assert_eq!(
            &source[layout.query_continuations[0].clone()],
            "  ?q=rust\n"
        );
        assert_eq!(layout.headers.len(), 1);
        assert_eq!(
            &source[layout.headers[0].content_bytes.clone()],
            "Accept: application/json"
        );
        assert_eq!(&source[layout.body_bytes.clone().unwrap()], "{\"ok\":true}");
    }

    #[test]
    fn format_http_block_roundtrips_through_parse_document() {
        let req = Request {
            method: "POST".into(),
            url: "{{baseUrl}}/users".into(),
            version: Some("HTTP/1.1".into()),
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: Some("{\"name\":\"Ada\"}".into()),
        };
        let rendered = req.format_http_block(&HttpBlockFormat {
            title: Some("Create user"),
            comments: &["Creates a new user".into()],
            request_id: Some("createUser"),
            query_lines: &["?dryRun=false".into()],
            commented_query_lines: &["&verbose=true".into()],
            commented_headers: &[],
            eol: "\n",
        });
        let doc = parse_document(&rendered);
        assert_eq!(doc.blocks.len(), 1);
        let block = &doc.blocks[0];
        assert_eq!(block.name, "Create user");
        assert_eq!(block.request_id.as_deref(), Some("createUser"));
        let parsed = block.request.as_ref().unwrap();
        assert_eq!(parsed.method, "POST");
        assert_eq!(parsed.url, "{{baseUrl}}/users?dryRun=false");
        assert_eq!(parsed.version.as_deref(), Some("HTTP/1.1"));
        assert_eq!(parsed.headers, req.headers);
        assert_eq!(parsed.body.as_deref(), Some("{\"name\":\"Ada\"}"));
    }

    #[test]
    fn handles_leading_bom_and_preserves_crlf_in_mutators() {
        // Leading UTF-8 BOM is stripped logically while keeping exact byte spans into `source`.
        let bom_src = "\u{feff}@id = 1\n### First\nGET https://example.test/{{id}}\n";
        let doc = parse_document(bom_src);
        let preamble = doc.preamble.as_ref().expect("preamble with BOM");
        assert_eq!(preamble.variable_names, vec!["id"]);
        assert_eq!(&bom_src[preamble.bytes.clone()], "@id = 1\n");
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(doc.blocks[0].name, "First");
        let layout = doc.blocks[0].layout.as_ref().unwrap();
        assert_eq!(&bom_src[layout.method_range.clone().unwrap()], "GET");

        let mut bom_bare = "\u{feff}GET https://example.test/ping\n".to_owned();
        let doc = parse_document(&bom_bare);
        assert!(doc.blocks[0].request.is_ok());
        assert!(rename_block(&mut bom_bare, &doc.blocks[0], "Ping"));
        assert_eq!(
            bom_bare,
            "\u{feff}### Ping\nGET https://example.test/ping\n"
        );

        // CRLF preservation in replace_block_body, replace_preamble, and append_request.
        let mut crlf =
            "@id = 1\r\n\r\n### First\r\nGET https://a.test\r\n\r\n### Second\r\nPOST https://b.test\r\n"
                .to_owned();
        let doc = parse_document(&crlf);
        replace_preamble(&mut crlf, doc.preamble.as_ref().unwrap(), "@id = 2");
        assert_eq!(
            crlf,
            "@id = 2\r\n### First\r\nGET https://a.test\r\n\r\n### Second\r\nPOST https://b.test\r\n"
        );

        let doc = parse_document(&crlf);
        replace_block_body(&mut crlf, &doc.blocks[0], "GET https://a.test/v2");
        assert_eq!(
            crlf,
            "@id = 2\r\n### First\r\nGET https://a.test/v2\r\n### Second\r\nPOST https://b.test\r\n"
        );

        append_request(&mut crlf, "Third");
        assert_eq!(
            crlf,
            "@id = 2\r\n### First\r\nGET https://a.test/v2\r\n### Second\r\nPOST https://b.test\r\n\r\n### Third\r\nGET https://example.com\r\n"
        );
        // Appending after an existing blank CRLF line does not add a duplicate blank line.
        crlf.push_str("\r\n");
        append_request(&mut crlf, "Fourth");
        assert!(
            crlf.ends_with(
                "GET https://example.com\r\n\r\n### Fourth\r\nGET https://example.com\r\n"
            )
        );
    }

    #[test]
    fn body_excludes_trailing_blank_lines_and_final_eol_before_separator_and_eof() {
        let form = "grant_type=client_credentials&audience={{audience}}";
        for eol in ["\n", "\r\n"] {
            let multi = format!(
                "### A{eol}POST https://x.test/a{eol}Content-Type: application/x-www-form-urlencoded{eol}{eol}{form}{eol}{eol}### B{eol}POST https://x.test/b{eol}{eol}{form}{eol}"
            );
            let blocks = parse(&multi);
            assert_eq!(
                blocks[0].request.as_ref().unwrap().body.as_deref(),
                Some(form)
            );
            assert_eq!(
                blocks[1].request.as_ref().unwrap().body.as_deref(),
                Some(form)
            );
            let no_final = format!("POST https://x.test/b{eol}{eol}{form}");
            assert_eq!(
                parse(&no_final)[0]
                    .request
                    .as_ref()
                    .unwrap()
                    .body
                    .as_deref(),
                Some(form)
            );
        }

        // Internal blank lines and endings are preserved verbatim.
        let internal = parse("POST https://x.test\n\na\r\n\nb\n\n\n### N\nGET https://x.test\n");
        assert_eq!(
            internal[0].request.as_ref().unwrap().body.as_deref(),
            Some("a\r\n\nb")
        );

        // Bodyless request followed by blank lines has no body.
        let bodyless = parse("GET https://x.test/a\n\n  \n\n### N\nGET https://x.test/b\n");
        assert_eq!(bodyless[0].request.as_ref().unwrap().body, None);
        assert!(bodyless[0].layout.as_ref().unwrap().body_bytes.is_none());
        assert!(
            bodyless[0]
                .layout
                .as_ref()
                .unwrap()
                .body_separator
                .is_some()
        );
    }

    #[test]
    fn trims_trailing_body_whitespace_edge_cases() {
        assert_eq!(trim_trailing_body_whitespace(""), "");
        assert_eq!(trim_trailing_body_whitespace(" \n\r\n "), "");
        assert_eq!(trim_trailing_body_whitespace("a"), "a");
        assert_eq!(trim_trailing_body_whitespace("a\n"), "a");
        assert_eq!(trim_trailing_body_whitespace("a\r\n\r\n\n"), "a");
        assert_eq!(trim_trailing_body_whitespace("a \n\n"), "a ");
        assert_eq!(trim_trailing_body_whitespace("a\n\nb\n"), "a\n\nb");
        assert_eq!(trim_trailing_body_whitespace("a\n  "), "a");
    }

    #[test]
    fn set_request_body_keeps_blank_separator_before_next_block_and_eof_newline() {
        let mut source =
            "### A\nPOST https://a.test\n\nold\n\n### B\nGET https://b.test\n".to_owned();
        let doc = parse_document(&source);
        assert!(set_request_body(
            &mut source,
            &doc.blocks[0],
            "new\nline\n\n"
        ));
        assert_eq!(
            source,
            "### A\nPOST https://a.test\n\nnew\nline\n\n### B\nGET https://b.test\n"
        );
        let doc = parse_document(&source);
        assert!(!set_request_body(&mut source, &doc.blocks[0], "new\nline"));
        assert!(set_request_body(&mut source, &doc.blocks[0], ""));
        assert_eq!(
            source,
            "### A\nPOST https://a.test\n\n### B\nGET https://b.test\n"
        );

        // Adding a body to a bodyless block followed by extra blank lines keeps them.
        let mut spaced = "POST https://a.test\n\n\n### B\nGET https://b.test".to_owned();
        let doc = parse_document(&spaced);
        assert!(set_request_body(&mut spaced, &doc.blocks[0], "x=1"));
        assert_eq!(
            spaced,
            "POST https://a.test\n\nx=1\n\n### B\nGET https://b.test"
        );

        // EOF final newline after the body is preserved when replacing.
        let mut eof = "POST https://a.test\n\nold\n".to_owned();
        let doc = parse_document(&eof);
        assert!(set_request_body(&mut eof, &doc.blocks[0], "new"));
        assert_eq!(eof, "POST https://a.test\n\nnew\n");
    }

    #[test]
    fn is_write_method_matches_case_insensitively() {
        for method in ["POST", "post", "Post", "PUT", "put", "PATCH", "PaTcH"] {
            assert!(is_write_method(method), "expected write method: {method}");
        }
        for method in ["GET", "DELETE", "HEAD", "OPTIONS", "TRACE", "CONNECT", ""] {
            assert!(
                !is_write_method(method),
                "unexpected write method: {method}"
            );
        }
    }

    #[test]
    fn raw_navigation_targets_and_navigation_byte_cover_preamble_middle_and_empty_blocks() {
        let empty_doc = parse_document("@host = https://a.test\n# just preamble\n");
        assert_eq!(raw_navigation_targets(&empty_doc, 0), (None, None));

        let text = concat!(
            "@host = https://a.test\n", // line 0 (preamble)
            "\n",                       // line 1 (preamble)
            "### First\n",              // line 2 (block 0)
            "POST {{host}}/login\n",    // line 3
            "\n",                       // line 4
            "### Empty\n",              // line 5 (block 1, empty before next ###)
            "### EmptyBlank\n",         // line 6 (block 2, empty with blank line before next ###)
            "\n",                       // line 7
            "### Bare\n",               // line 8 (block 3, bare URL)
            "https://a.test/health\n",  // line 9
            "### Broken\n",             // line 10 (block 4, malformed)
            "GET\n",                    // line 11
        );
        let doc = parse_document(text);
        assert_eq!(doc.blocks.len(), 5);

        // Preamble: no previous request; next enters block 0 (not block 1).
        assert_eq!(raw_navigation_targets(&doc, 0), (None, Some(0)));
        assert_eq!(raw_navigation_targets(&doc, 1), (None, Some(0)));
        // Inside each block: strict neighbors, disabled at boundaries.
        assert_eq!(raw_navigation_targets(&doc, 2), (None, Some(1)));
        assert_eq!(raw_navigation_targets(&doc, 3), (None, Some(1)));
        assert_eq!(raw_navigation_targets(&doc, 5), (Some(0), Some(2)));
        assert_eq!(raw_navigation_targets(&doc, 6), (Some(1), Some(3)));
        assert_eq!(raw_navigation_targets(&doc, 9), (Some(2), Some(4)));
        assert_eq!(raw_navigation_targets(&doc, 11), (Some(3), None));
        // Past EOF: previous enters the last block, next is None.
        assert_eq!(raw_navigation_targets(&doc, 100), (Some(4), None));

        // Navigation bytes land on method / URL / malformed body / empty separator.
        assert!(text[doc.blocks[0].navigation_byte(text)..].starts_with("POST {{host}}/login"));
        assert!(text[doc.blocks[1].navigation_byte(text)..].starts_with("### Empty\n"));
        assert!(text[doc.blocks[2].navigation_byte(text)..].starts_with("### EmptyBlank\n"));
        assert!(text[doc.blocks[3].navigation_byte(text)..].starts_with("https://a.test/health"));
        assert!(text[doc.blocks[4].navigation_byte(text)..].starts_with("GET\n"));
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        fn arb_eol() -> impl Strategy<Value = &'static str> {
            prop_oneof![Just("\n"), Just("\r\n")]
        }

        fn arb_body_line() -> impl Strategy<Value = String> {
            // Avoid lines starting with `###` so generated bodies stay inside block 0.
            prop_oneof![
                "[a-zA-Z0-9 _=&.:/\u{00e9}\u{1f680}]{0,16}",
                Just(String::new()),
                Just("   ".to_owned()),
            ]
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(64))]

            #[test]
            fn trim_trailing_body_whitespace_is_idempotent_and_exact(
                lines in prop::collection::vec((arb_body_line(), arb_eol()), 0..6),
                tail in arb_body_line(),
            ) {
                let mut text = String::new();
                for (line, eol) in lines {
                    text.push_str(&line);
                    text.push_str(eol);
                }
                text.push_str(&tail);

                let trimmed = trim_trailing_body_whitespace(&text);
                prop_assert!(text.starts_with(trimmed));
                prop_assert_eq!(trim_trailing_body_whitespace(trimmed), trimmed);
                prop_assert_eq!(trimmed.is_empty(), text.trim().is_empty());
                prop_assert!(!trimmed.ends_with('\n'));
                if !trimmed.is_empty() {
                    prop_assert_eq!(trimmed.trim_end(), text.trim_end());
                }
            }

            #[test]
            fn parser_and_set_request_body_preserve_trailing_separators_and_roundtrip(
                lines in prop::collection::vec((arb_body_line(), arb_eol()), 0..5),
                trailing_blanks in prop::collection::vec(("[ \t]{0,3}", arb_eol()), 0..4),
                has_following in any::<bool>(),
            ) {
                let mut raw_body = String::new();
                for (line, eol) in &lines {
                    raw_body.push_str(line);
                    raw_body.push_str(eol);
                }
                for (ws, eol) in &trailing_blanks {
                    raw_body.push_str(ws);
                    raw_body.push_str(eol);
                }
                let expected_body = trim_trailing_body_whitespace(&raw_body);
                let mut source = format!("### First\nPOST https://a.test\n\n{raw_body}");
                let suffix = if has_following {
                    "### Second\nGET https://b.test\n"
                } else {
                    ""
                };
                source.push_str(suffix);

                let doc = parse_document(&source);
                prop_assert_eq!(doc.blocks.len(), if has_following { 2 } else { 1 });
                let block = &doc.blocks[0];
                let parsed_body = block.request.as_ref().unwrap().body.as_deref();
                let editable = editable_request_body(&source, block);

                if expected_body.is_empty() {
                    prop_assert_eq!(parsed_body, None);
                    prop_assert_eq!(editable, None);
                } else {
                    prop_assert_eq!(parsed_body, Some(expected_body));
                    prop_assert_eq!(editable, Some(expected_body));
                    prop_assert!(!expected_body.ends_with('\n'));

                    // Calling set_request_body with extra trailing blanks is a no-op.
                    let mut unchanged = source.clone();
                    let with_blanks = format!("{expected_body}\n   \r\n");
                    prop_assert!(!set_request_body(&mut unchanged, block, &with_blanks));
                    prop_assert_eq!(unchanged, source.clone());

                    // Replacing preserves everything outside `layout.body_bytes`.
                    let layout = block.layout.as_ref().unwrap();
                    let range = layout.body_bytes.clone().unwrap();
                    let before = source[..range.start].to_owned();
                    let after = source[range.end..].to_owned();
                    let mut replaced = source.clone();
                    prop_assert!(set_request_body(&mut replaced, block, "replaced-body\n\n"));
                    prop_assert_eq!(
                        replaced,
                        format!("{before}replaced-body{after}")
                    );
                }
            }

            #[test]
            fn raw_navigation_steps_through_every_block_in_order_without_wrapping(
                has_bom in any::<bool>(),
                has_preamble in any::<bool>(),
                kinds in prop::collection::vec(0u8..5, 1..7),
                eol in arb_eol(),
            ) {
                let mut source = String::new();
                if has_bom {
                    source.push('\u{feff}');
                }
                if has_preamble {
                    source.push_str("@host = https://a.test");
                    source.push_str(eol);
                    source.push_str(eol);
                }
                for (idx, kind) in kinds.iter().enumerate() {
                    match kind {
                        0 => {
                            source.push_str(&format!("### Req {idx} 🚀{eol}POST {{{{host}}}}/{idx}{eol}{eol}"));
                        }
                        1 => {
                            source.push_str(&format!("### Bare {idx}{eol}https://a.test/{idx}{eol}"));
                        }
                        2 => {
                            source.push_str(&format!("### Broken {idx}{eol}GET{eol}"));
                        }
                        3 => {
                            source.push_str(&format!("### Empty {idx}{eol}"));
                        }
                        _ => {
                            source.push_str(&format!("### With id {idx}{eol}# @name r{idx}{eol}DELETE {{{{host}}}}/{idx}{eol}"));
                        }
                    }
                }

                let doc = parse_document(&source);
                let n = doc.blocks.len();
                prop_assert_eq!(n, kinds.len());

                // Every block's navigation_byte is a valid char boundary inside the block itself.
                for (i, block) in doc.blocks.iter().enumerate() {
                    let byte = block.navigation_byte(&source);
                    prop_assert!(source.is_char_boundary(byte));
                    prop_assert!(byte >= block.bytes.start && byte <= block.bytes.end);
                    let char_idx = crate::code_editor::byte_to_char_index(&source, byte);
                    let line = cursor_line(&source, char_idx);
                    prop_assert!(
                        block.lines.contains(&line),
                        "block {i} navigation line {line} not in {:?}",
                        block.lines
                    );
                    prop_assert_eq!(
                        raw_target(&doc, line),
                        Some(RawTarget {
                            index: i,
                            at_cursor: true,
                        })
                    );
                    prop_assert_eq!(
                        raw_navigation_targets(&doc, line),
                        (i.checked_sub(1), (i + 1 < n).then_some(i + 1))
                    );
                }

                // Stepping forward from line 0 visits every block 0..n in order, then stops.
                let mut visited = Vec::new();
                let mut line = 0usize;
                if let Some(target) = raw_target(&doc, line)
                    && target.at_cursor
                {
                    visited.push(target.index);
                }
                while let (_, Some(next_idx)) = raw_navigation_targets(&doc, line) {
                    visited.push(next_idx);
                    let byte = doc.blocks[next_idx].navigation_byte(&source);
                    line = cursor_line(&source, crate::code_editor::byte_to_char_index(&source, byte));
                }
                prop_assert_eq!(visited, (0..n).collect::<Vec<_>>());

                // Stepping backward from the last block visits (n-2)..=0 in reverse, then stops.
                let mut back = Vec::new();
                while let (Some(prev_idx), _) = raw_navigation_targets(&doc, line) {
                    back.push(prev_idx);
                    let byte = doc.blocks[prev_idx].navigation_byte(&source);
                    line = cursor_line(&source, crate::code_editor::byte_to_char_index(&source, byte));
                }
                prop_assert_eq!(back, (0..n.saturating_sub(1)).rev().collect::<Vec<_>>());
            }
        }
    }
}
