use crate::{
    csv_table::{self, CsvTable},
    http::HttpResponse,
    json_tree::JsonTree,
    markup::{self, MarkupDocument, MarkupFlavor},
    response_format::{ResponseFormat, header_format, sniff_format},
    script::HookReport,
    sse::{self, SseStream},
    yaml,
};
use std::sync::Arc;

#[derive(Default, PartialEq, Eq, Clone, Copy, Debug)]
pub enum ResponseTab {
    #[default]
    Body,
    Headers,
    Scripts,
}

/// Non-JSON response artifacts prepared once on the HTTP worker thread.
#[derive(Clone, Debug)]
pub enum PreparedResponseBody {
    /// Pretty-printed XML/HTML with fold regions.
    Markup(Arc<MarkupDocument>),
    /// YAML pretty text plus a foldable tree.
    Yaml {
        pretty: Option<String>,
        tree: Option<Arc<JsonTree>>,
    },
    /// CSV/TSV table.
    Table(Arc<CsvTable>),
    /// Server-Sent Events.
    Events(Arc<SseStream>),
}

impl PreparedResponseBody {
    /// Formatted text for copying, when the format has a text representation.
    pub fn formatted_text(&self) -> Option<&str> {
        match self {
            PreparedResponseBody::Markup(document) => Some(document.text.as_str()),
            PreparedResponseBody::Yaml { pretty, .. } => pretty.as_deref(),
            PreparedResponseBody::Table(_) | PreparedResponseBody::Events(_) => None,
        }
    }

    /// Approximate retained heap size, used by the bounded response cache.
    pub fn approx_bytes(&self) -> usize {
        match self {
            PreparedResponseBody::Markup(document) => {
                document.text.len()
                    + document.folds.len() * std::mem::size_of::<markup::MarkupFold>()
            }
            PreparedResponseBody::Yaml { pretty, tree } => {
                pretty.as_ref().map_or(0, String::len)
                    + tree.as_ref().map_or(0, |tree| tree.approx_bytes())
            }
            PreparedResponseBody::Table(table) => table
                .rows
                .iter()
                .chain(std::iter::once(&table.headers))
                .flatten()
                .map(|cell| cell.len() + std::mem::size_of::<String>())
                .sum(),
            PreparedResponseBody::Events(stream) => stream
                .events
                .iter()
                .map(|event| {
                    event.data.len()
                        + event.event.as_ref().map_or(0, String::len)
                        + event.id.as_ref().map_or(0, String::len)
                        + event.comments.iter().map(String::len).sum::<usize>()
                })
                .sum(),
        }
    }
}

/// Prepare the inspection artifacts for a non-JSON response body.
///
/// Returns `None` when the format has no dedicated renderer, or when the body
/// cannot be prepared (invalid UTF-8, malformed markup, oversized input) so the
/// response panel can fall back to the raw view.
pub fn prepare_body(
    format: ResponseFormat,
    body: &[u8],
    content_type: Option<&str>,
) -> Option<PreparedResponseBody> {
    match format {
        ResponseFormat::Xml | ResponseFormat::Html => {
            let text = std::str::from_utf8(body).ok()?;
            let flavor = if format == ResponseFormat::Html {
                MarkupFlavor::Html
            } else {
                MarkupFlavor::Xml
            };
            markup::pretty_print(text, flavor)
                .map(|document| PreparedResponseBody::Markup(Arc::new(document)))
        }
        ResponseFormat::Yaml => {
            let (pretty, tree) = yaml::prepare_yaml(body);
            (pretty.is_some() || tree.is_some())
                .then_some(PreparedResponseBody::Yaml { pretty, tree })
        }
        ResponseFormat::Csv => {
            let text = std::str::from_utf8(body).ok()?;
            let delimiter = content_type.and_then(csv_table::delimiter_for_content_type);
            csv_table::parse_table(text, delimiter)
                .map(|table| PreparedResponseBody::Table(Arc::new(table)))
        }
        ResponseFormat::Sse => {
            let text = std::str::from_utf8(body).ok()?;
            sse::parse_sse(text).map(|stream| PreparedResponseBody::Events(Arc::new(stream)))
        }
        ResponseFormat::Json | ResponseFormat::Image(_) | ResponseFormat::Plain => None,
    }
}

/// Index line byte ranges (excluding trailing `\r`/`\n`) and maximum line length in chars.
pub fn index_lines(text: &str) -> (Vec<std::ops::Range<usize>>, usize) {
    if text.is_empty() {
        return (Vec::new(), 0);
    }
    let mut lines = Vec::new();
    let mut max_chars = 0usize;
    let mut start = 0usize;
    let bytes = text.as_bytes();
    for (idx, &byte) in bytes.iter().enumerate() {
        if byte == b'\n' {
            let end = if idx > start && bytes[idx - 1] == b'\r' {
                idx - 1
            } else {
                idx
            };
            max_chars = max_chars.max(text[start..end].chars().count());
            lines.push(start..end);
            start = idx + 1;
        }
    }
    if start < bytes.len() {
        max_chars = max_chars.max(text[start..].chars().count());
        lines.push(start..bytes.len());
    } else if bytes.last() == Some(&b'\n') {
        lines.push(start..start);
    }
    (lines, max_chars)
}

/// Format of a response body: the declared `Content-Type` when recognized,
/// otherwise the JSON parse result, otherwise body sniffing.
pub fn resolve_format(
    headers: &[(String, String)],
    body: &[u8],
    parsed_json: bool,
) -> ResponseFormat {
    match header_format(headers) {
        Some(format) => format,
        None if parsed_json => ResponseFormat::Json,
        None => match sniff_format(body) {
            // `prepare_json` already failed (or was skipped), so don't mislabel
            // plain-text logs like `[INFO] started` as JSON.
            ResponseFormat::Json => ResponseFormat::Plain,
            other => other,
        },
    }
}

#[derive(Default)]
pub struct ResponseState {
    pub origin: String,
    pub pending: bool,
    pub response: Option<HttpResponse>,
    pub script_report: Option<HookReport>,
    pub cached_as: Option<String>,
    pub error: Option<String>,
    pub body_text: String,
    pub binary: bool,
    pub tab: ResponseTab,
    pub raw: bool,
    /// Detected body format, used to pick the body renderer.
    pub format: ResponseFormat,
}

impl ResponseState {
    pub fn begin(&mut self, origin: String) {
        self.origin = origin;
        self.pending = true;
        self.response = None;
        self.script_report = None;
        self.cached_as = None;
        self.error = None;
        self.body_text.clear();
        self.binary = false;
        self.format = ResponseFormat::Plain;
    }

    /// Record a local pre-send validation/preparation error without wiping a previous response
    /// or resetting the user's selected tab / raw-view preference.
    pub fn set_pre_send_error(&mut self, origin: String, error: String) {
        self.pending = false;
        if self.response.is_none() && self.script_report.is_none() {
            self.origin = origin;
        }
        self.error = Some(error);
    }

    pub fn dismiss_error(&mut self) {
        self.error = None;
    }

    pub fn finish_with_script(
        &mut self,
        result: anyhow::Result<HttpResponse>,
        report: Option<HookReport>,
    ) {
        self.pending = false;
        match result {
            Ok(response) => {
                match std::str::from_utf8(&response.body) {
                    Ok(text) if !text.contains('\0') => {
                        self.binary = false;
                        self.body_text = text.to_owned();
                    }
                    _ => {
                        self.binary = true;
                        self.body_text = hex_preview(&response.body);
                    }
                }
                self.format = response.format;
                self.response = Some(response);
                // After-hook errors and failed tests stay in `script_report` without hiding the response.
                self.error = None;
                self.script_report = report;
                if self.tab == ResponseTab::Scripts && self.script_report.is_none() {
                    self.tab = ResponseTab::Body;
                }
            }
            Err(error) => {
                self.response = None;
                self.cached_as = None;
                self.body_text.clear();
                self.binary = false;
                self.format = ResponseFormat::Plain;
                self.error = Some(format!("{error:#}"));
                let auto_scripts_tab = report
                    .as_ref()
                    .is_some_and(|r| r.aborted.is_some() || r.has_hook_error());
                self.script_report = report;
                if auto_scripts_tab {
                    self.tab = ResponseTab::Scripts;
                } else if self.tab == ResponseTab::Scripts && self.script_report.is_none() {
                    self.tab = ResponseTab::Body;
                }
            }
        }
    }

    /// Whether the active tab has copyable content, without allocating or cloning it.
    pub fn can_copy(&self) -> bool {
        match self.tab {
            ResponseTab::Scripts => self.script_report.is_some(),
            ResponseTab::Body | ResponseTab::Headers => self.response.is_some(),
        }
    }

    pub fn copy_text(&self) -> Option<String> {
        if self.tab == ResponseTab::Scripts {
            return self.script_report.as_ref().map(HookReport::format_text);
        }
        let response = self.response.as_ref()?;
        Some(match self.tab {
            ResponseTab::Body => {
                if self.raw {
                    self.body_text.clone()
                } else if response.json_tree.is_some()
                    && let Some(pretty) = format_pretty_json(&response.body)
                {
                    pretty
                } else {
                    response
                        .prepared
                        .as_ref()
                        .and_then(PreparedResponseBody::formatted_text)
                        .unwrap_or(&self.body_text)
                        .to_owned()
                }
            }
            ResponseTab::Headers => response
                .headers
                .iter()
                .map(|(name, value)| format!("{name}: {value}\n"))
                .collect(),
            ResponseTab::Scripts => unreachable!(),
        })
    }
}

/// Parse JSON once on the HTTP worker to produce the foldable [`JsonTree`]
/// (moving the owned `serde_json::Value` directly). Pretty-printed text is formatted
/// on demand in [`ResponseState::copy_text`] to avoid retaining up to 32 MiB per response.
pub fn prepare_json(body: &[u8]) -> Option<Arc<JsonTree>> {
    let value =
        serde_json::from_slice::<serde_json::Value>(crate::strip_utf8_bom_bytes(body)).ok()?;
    Some(Arc::new(JsonTree::from_value(value)))
}

/// Format a JSON response body as pretty-printed text on demand (bounded to 32 MiB).
pub fn format_pretty_json(body: &[u8]) -> Option<String> {
    format_pretty_json_limited(body, 32 * 1024 * 1024)
}

fn format_pretty_json_limited(body: &[u8], max_bytes: usize) -> Option<String> {
    let value =
        serde_json::from_slice::<serde_json::Value>(crate::strip_utf8_bom_bytes(body)).ok()?;
    let mut buffer = crate::LimitedBuffer::new(max_bytes, "Pretty JSON size limit exceeded");
    serde_json::to_writer_pretty(&mut buffer, &value).ok()?;
    String::from_utf8(buffer.into_bytes()).ok()
}

/// Maximum number of bytes rendered in [`hex_preview`].
pub const HEX_PREVIEW_MAX_BYTES: usize = 4096;

pub fn hex_preview(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::new();
    for (row, chunk) in bytes[..bytes.len().min(HEX_PREVIEW_MAX_BYTES)]
        .chunks(16)
        .enumerate()
    {
        let _ = write!(text, "{:08x}  ", row * 16);
        for byte in chunk {
            let _ = write!(text, "{byte:02x} ");
        }
        text.push('\n');
    }
    text
}

/// Format a byte count concisely for response size badges (`512 B`, `1.5 KB`, `2.00 MB`).
pub fn format_bytes(bytes: usize) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let kb = bytes as f64 / 1024.0;
    // Switch to MB before one decimal of KB would round up to the next unit, so a body
    // just under 1 MiB shows `1.00 MB` instead of `1024.0 KB`.
    if kb < 1023.95 {
        format!("{kb:.1} KB")
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(headers: Vec<(String, String)>, body: &[u8]) -> HttpResponse {
        let format = resolve_format(&headers, body, false);
        HttpResponse {
            status: 200,
            reason: "OK".into(),
            url: "http://localhost".into(),
            elapsed: std::time::Duration::ZERO,
            headers,
            body: body.to_vec(),
            json_tree: None,
            format,
            prepared: prepare_body(format, body, None),
        }
    }

    #[test]
    fn prepares_each_non_json_format_and_reports_the_detected_format() {
        let xml = response(
            vec![("Content-Type".into(), "text/xml".into())],
            b"<root><a>1</a></root>",
        );
        assert_eq!(xml.format, ResponseFormat::Xml);
        assert!(matches!(
            xml.prepared,
            Some(PreparedResponseBody::Markup(_))
        ));
        let Some(PreparedResponseBody::Markup(document)) = &xml.prepared else {
            unreachable!()
        };
        assert_eq!(document.text, "<root>\n  <a>1</a>\n</root>");
        assert_eq!(document.folds.len(), 1);

        let html = response(
            vec![("content-type".into(), "text/html; charset=utf-8".into())],
            b"<html><body>hi<br></body></html>",
        );
        assert_eq!(html.format, ResponseFormat::Html);
        assert!(matches!(
            html.prepared,
            Some(PreparedResponseBody::Markup(_))
        ));

        let yaml = response(
            vec![("Content-Type".into(), "application/yaml".into())],
            b"a: 1\nb:\n  - x\n",
        );
        assert_eq!(yaml.format, ResponseFormat::Yaml);
        let Some(PreparedResponseBody::Yaml { pretty, tree }) = &yaml.prepared else {
            unreachable!()
        };
        assert!(pretty.as_deref().is_some_and(|text| text.contains("a: 1")));
        assert!(tree.as_ref().is_some_and(|tree| tree.has_foldable_nodes()));

        let csv = response(
            vec![("Content-Type".into(), "text/csv".into())],
            b"id,name\n1,Ada\n",
        );
        assert_eq!(csv.format, ResponseFormat::Csv);
        let Some(PreparedResponseBody::Table(table)) = &csv.prepared else {
            unreachable!()
        };
        assert_eq!(table.headers, ["id", "name"]);
        assert_eq!(table.rows.len(), 1);

        let sse = response(
            vec![("Content-Type".into(), "text/event-stream".into())],
            b"event: ping\ndata: {}\n\n",
        );
        assert_eq!(sse.format, ResponseFormat::Sse);
        let Some(PreparedResponseBody::Events(stream)) = &sse.prepared else {
            unreachable!()
        };
        assert_eq!(stream.events.len(), 1);
        assert_eq!(stream.events[0].display_name(), "ping");

        let image = response(
            vec![("Content-Type".into(), "image/png".into())],
            b"\x89PNG\r\n\x1a\n\x00",
        );
        assert!(image.format.is_image());
        assert!(image.prepared.is_none());
    }

    #[test]
    fn unparseable_bodies_stay_raw_and_formatted_text_is_copyable() {
        // Malformed XML falls back to the raw view.
        let broken = response(
            vec![("Content-Type".into(), "text/xml".into())],
            b"<root><a></root>",
        );
        assert_eq!(broken.format, ResponseFormat::Xml);
        assert!(broken.prepared.is_none());

        // Non-UTF-8 bodies cannot be prepared.
        let binary = response(
            vec![("Content-Type".into(), "text/csv".into())],
            &[0xff, 0xfe, 0x00],
        );
        assert!(binary.prepared.is_none());

        let xml = response(
            vec![("Content-Type".into(), "text/xml".into())],
            b"<root><a>1</a></root>",
        );
        let mut state = ResponseState::default();
        state.begin("test".into());
        state.finish_with_script(Ok(xml), None);
        assert_eq!(state.format, ResponseFormat::Xml);
        assert_eq!(
            state.copy_text().as_deref(),
            Some("<root>\n  <a>1</a>\n</root>")
        );
        state.raw = true;
        assert_eq!(state.copy_text().as_deref(), Some("<root><a>1</a></root>"));
    }

    #[test]
    fn format_resolution_prefers_headers_then_json_then_sniffing() {
        let plain = vec![("Content-Type".into(), "text/plain".into())];
        assert_eq!(
            resolve_format(&plain, b"{\"a\":1}", true),
            ResponseFormat::Json
        );
        assert_eq!(
            resolve_format(&plain, b"words", false),
            ResponseFormat::Plain
        );
        assert_eq!(resolve_format(&[], b"<root/>", false), ResponseFormat::Xml);
        let declared = vec![("Content-Type".into(), "text/csv".into())];
        assert_eq!(
            resolve_format(&declared, b"{\"a\":1}", true),
            ResponseFormat::Csv
        );
    }

    #[test]
    fn handles_binary_and_empty_bodies_without_losing_byte_count() {
        for body in [vec![0, 255, 1], Vec::new()] {
            let mut state = ResponseState::default();
            state.begin("workspace / request.http · test".into());
            state.finish_with_script(
                Ok(HttpResponse {
                    status: 200,
                    reason: "OK".into(),
                    url: "http://localhost".into(),
                    elapsed: std::time::Duration::ZERO,
                    headers: Vec::new(),
                    body: body.clone(),
                    json_tree: None,
                    format: crate::response_format::ResponseFormat::Plain,
                    prepared: None,
                }),
                None,
            );
            assert!(!state.pending);
            assert_eq!(state.response.as_ref().unwrap().body, body);
            assert_eq!(state.binary, !body.is_empty());
        }
        assert_eq!(hex_preview(&[0, 255]), "00000000  00 ff \n");
    }

    #[test]
    fn new_send_clears_previous_response_and_keeps_request_origin() {
        let mut state = ResponseState::default();
        state.begin("old request".into());
        state.finish_with_script(Err(anyhow::anyhow!("old error")), None);
        state.begin("new request".into());
        assert!(state.error.is_none());
        assert!(state.response.is_none());
        assert!(state.pending);
        state.finish_with_script(Err(anyhow::anyhow!("connection refused")), None);
        assert!(!state.pending);
        assert_eq!(state.origin, "new request");
        assert_eq!(state.error.as_deref(), Some("connection refused"));
    }

    #[test]
    fn pretty_json_strips_leading_utf8_bom() {
        let body = "\u{feff}{\"ok\":true}".as_bytes();
        assert!(format_pretty_json(body).is_some());
        assert!(prepare_json(body).is_some());
    }

    #[test]
    fn pretty_json_preserves_member_order_and_large_numbers() {
        let body = br#"{"z":9007199254740993123456789,"a":{"flag":true},"list":[1,2]}"#;
        let pretty = format_pretty_json(body).unwrap();
        assert!(pretty.starts_with("{\n  \"z\": 9007199254740993123456789,\n  \"a\": {"));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&pretty).unwrap(),
            serde_json::from_slice::<serde_json::Value>(body).unwrap()
        );
        assert_eq!(format_pretty_json(b"42").as_deref(), Some("42"));
        for invalid in [b"not json".as_slice(), b"{broken", b"", &[255, 0]] {
            assert!(format_pretty_json(invalid).is_none());
        }
    }

    #[test]
    fn raw_body_and_wire_size_are_retained_with_lazy_pretty_json_copy() {
        let body = br#"{"a":1,"b":2}"#.to_vec();
        let mut state = ResponseState::default();
        state.begin("test".into());
        state.finish_with_script(
            Ok(HttpResponse {
                status: 200,
                reason: "OK".into(),
                url: "http://localhost".into(),
                elapsed: std::time::Duration::ZERO,
                headers: Vec::new(),
                json_tree: prepare_json(&body),
                format: crate::response_format::ResponseFormat::Json,
                prepared: None,
                body: body.clone(),
            }),
            None,
        );
        assert_eq!(state.body_text.as_bytes(), body);
        assert_eq!(state.response.as_ref().unwrap().body.len(), body.len());
        assert!(state.copy_text().unwrap().contains('\n'));
        assert!(!state.raw);
        state.raw = true;
        assert_eq!(state.copy_text().as_deref(), Some(r#"{"a":1,"b":2}"#));
    }

    #[test]
    fn large_pretty_output_and_excessive_json_depth_fall_back_to_raw() {
        assert!(format_pretty_json_limited(br#"{"a":[1,2,3]}"#, 10).is_none());
        let deep = format!("{}0{}", "[".repeat(130), "]".repeat(130));
        assert!(prepare_json(deep.as_bytes()).is_none());
        assert!(format_pretty_json(deep.as_bytes()).is_none());
    }

    #[test]
    fn begin_preserves_tab_and_raw_and_pre_send_error_keeps_previous_response() {
        let mut state = ResponseState::default();
        state.begin("first".into());
        state.finish_with_script(
            Ok(HttpResponse {
                status: 200,
                reason: "OK".into(),
                url: "http://localhost/ok".into(),
                elapsed: std::time::Duration::ZERO,
                headers: vec![("x-ok".into(), "1".into())],
                body: br#"{"ok":true}"#.to_vec(),
                json_tree: prepare_json(br#"{"ok":true}"#),
                format: crate::response_format::ResponseFormat::Plain,
                prepared: None,
            }),
            None,
        );
        state.tab = ResponseTab::Headers;
        state.raw = true;

        // Pre-send error preserves previous response, origin, tab, and raw.
        state.set_pre_send_error("second".into(), "Missing variable: foo".into());
        assert!(!state.pending);
        assert_eq!(state.error.as_deref(), Some("Missing variable: foo"));
        assert_eq!(state.origin, "first");
        assert!(state.response.is_some());
        assert_eq!(state.tab, ResponseTab::Headers);
        assert!(state.raw);

        // Dismiss clears only the error.
        state.dismiss_error();
        assert!(state.error.is_none());
        assert!(state.response.is_some());

        // Real send clears old response & error, but preserves tab and raw.
        state.begin("second".into());
        assert!(state.pending);
        assert!(state.response.is_none());
        assert!(state.error.is_none());
        assert_eq!(state.origin, "second");
        assert_eq!(state.tab, ResponseTab::Headers);
        assert!(state.raw);
    }

    #[test]
    fn scripts_tab_auto_selects_on_before_error_and_copies_without_http_response() {
        use crate::script::{
            HookExecution, HookPhase, LogEntry, LogLevel, ScriptError, ScriptErrorKind,
        };
        use std::time::Duration;

        let mut state = ResponseState::default();
        state.begin("run".into());
        let mut report = HookReport::default();
        report.logs.push(LogEntry {
            level: LogLevel::Log,
            message: "before boom".into(),
        });
        report.hooks.push(HookExecution {
            phase: HookPhase::BeforeEach,
            elapsed: Duration::from_millis(5),
            error: Some(ScriptError::new(ScriptErrorKind::Runtime, "boom")),
        });
        state.finish_with_script(Err(anyhow::anyhow!("boom")), Some(report));
        assert_eq!(state.tab, ResponseTab::Scripts);
        assert!(state.response.is_none());
        let copied = state
            .copy_text()
            .expect("Scripts tab should copy even without response");
        assert!(copied.contains("before boom"));
        assert!(copied.contains("ERROR: boom"));
    }

    #[test]
    fn can_copy_matches_copy_text_availability_across_tabs() {
        let mut state = ResponseState::default();
        for tab in [
            ResponseTab::Body,
            ResponseTab::Headers,
            ResponseTab::Scripts,
        ] {
            state.tab = tab;
            assert!(!state.can_copy());
            assert!(state.copy_text().is_none());
        }

        // Script report only (no HTTP response): only Scripts tab can copy.
        state.finish_with_script(Err(anyhow::anyhow!("aborted")), Some(HookReport::default()));
        for tab in [
            ResponseTab::Body,
            ResponseTab::Headers,
            ResponseTab::Scripts,
        ] {
            state.tab = tab;
            assert_eq!(state.can_copy(), state.copy_text().is_some());
        }
        state.tab = ResponseTab::Scripts;
        assert!(state.can_copy());
        state.tab = ResponseTab::Body;
        assert!(!state.can_copy());

        // HTTP response only (no script report): Body and Headers can copy, Scripts cannot.
        state.finish_with_script(Ok(response(vec![], br#"{"ok":true}"#)), None);
        for tab in [
            ResponseTab::Body,
            ResponseTab::Headers,
            ResponseTab::Scripts,
        ] {
            state.tab = tab;
            assert_eq!(state.can_copy(), state.copy_text().is_some());
        }
        state.tab = ResponseTab::Body;
        assert!(state.can_copy());
        state.tab = ResponseTab::Headers;
        assert!(state.can_copy());
        state.tab = ResponseTab::Scripts;
        assert!(!state.can_copy());
    }

    #[test]
    fn prepared_yaml_approx_bytes_uses_tree_approx_bytes() {
        let long_val = "x".repeat(4096);
        let body = format!("payload: \"{long_val}\"\n");
        let prepared = prepare_body(ResponseFormat::Yaml, body.as_bytes(), None)
            .expect("YAML body should prepare");
        let PreparedResponseBody::Yaml { pretty, tree } = &prepared else {
            panic!("expected PreparedResponseBody::Yaml");
        };
        let tree = tree.as_ref().expect("YAML tree");
        let expected = pretty.as_ref().map_or(0, String::len) + tree.approx_bytes();
        assert_eq!(prepared.approx_bytes(), expected);
        assert!(prepared.approx_bytes() > long_val.len() * 2);
    }

    #[test]
    fn formats_byte_sizes_concisely() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.00 MB");
    }

    #[test]
    fn promotes_to_megabytes_before_kilobytes_round_up() {
        // One decimal of KB must never render as the next unit (`1024.0 KB`).
        assert_eq!(format_bytes(1024 * 1024 - 1), "1.00 MB");
        assert_eq!(format_bytes(1024 * 1024), "1.00 MB");
        assert_eq!(format_bytes(1024 * 1023), "1023.0 KB");
        assert_eq!(format_bytes(1024 * 1024 - 512), "1023.5 KB");
    }
}
