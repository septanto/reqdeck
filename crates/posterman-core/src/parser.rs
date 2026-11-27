use anyhow::{Result, bail};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub version: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

#[derive(Debug)]
pub struct RequestBlock {
    pub name: String,
    /// Zero-based lines, including the separator and the final cursor position.
    pub lines: Range<usize>,
    pub request: Result<Request, String>,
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
    starts
        .windows(2)
        .filter_map(|bounds| {
            let range = bounds[0]..bounds[1];
            let separator = lines[range.start].trim().strip_prefix("###");
            if separator.is_none() && lines[range.clone()].iter().all(|line| is_preamble(line)) {
                return None;
            }
            let name = separator
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or("Unnamed request")
                .to_owned();
            let first = range.start + usize::from(separator.is_some());
            let request = parse_request(source, &lines, &offsets, first..range.end)
                .map_err(|error| format!("Line {}: {error:#}", range.start + 1));
            Some(RequestBlock {
                name,
                lines: range,
                request,
            })
        })
        .collect()
}

fn comment(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with('#') || line.starts_with("//")
}

fn is_preamble(line: &str) -> bool {
    line.trim().is_empty() || comment(line) || line.trim_start().starts_with('@')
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
}
