use crate::{http::HttpResponse, json_tree::JsonTree, script::HookReport};
use std::sync::Arc;

#[derive(Default, PartialEq, Eq, Clone, Copy, Debug)]
pub enum ResponseTab {
    #[default]
    Body,
    Headers,
    Scripts,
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

    pub fn finish(&mut self, result: anyhow::Result<HttpResponse>) {
        self.finish_with_script(result, None);
    }

    pub fn finish_with_script(
        &mut self,
        result: anyhow::Result<HttpResponse>,
        report: Option<HookReport>,
    ) {
        self.pending = false;
        match result {
            Ok(response) => {
                self.binary =
                    std::str::from_utf8(&response.body).is_err() || response.body.contains(&0);
                self.body_text = if self.binary {
                    hex_preview(&response.body)
                } else {
                    String::from_utf8_lossy(&response.body).into_owned()
                };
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

    pub fn copy_text(&self) -> Option<String> {
        if self.tab == ResponseTab::Scripts {
            return self.script_report.as_ref().map(HookReport::format_text);
        }
        let response = self.response.as_ref()?;
        Some(match self.tab {
            ResponseTab::Body => {
                if self.raw {
                    self.body_text.clone()
                } else {
                    response
                        .pretty_json
                        .as_ref()
                        .unwrap_or(&self.body_text)
                        .clone()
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

/// Preserve member ordering and arbitrary-precision numbers. A bounded writer
/// avoids huge allocations from indentation; invalid/deep/oversized JSON stays raw.
pub fn pretty_json(body: &[u8]) -> Option<String> {
    prepare_json_limited(body, 32 * 1024 * 1024).0
}

/// Parse JSON once on the HTTP worker to produce both pretty-printed text (for copy)
/// and the foldable [`JsonTree`] (moving the owned `serde_json::Value` directly).
pub fn prepare_json(body: &[u8]) -> (Option<String>, Option<Arc<JsonTree>>) {
    prepare_json_limited(body, 32 * 1024 * 1024)
}

fn prepare_json_limited(body: &[u8], max_bytes: usize) -> (Option<String>, Option<Arc<JsonTree>>) {
    struct LimitedBuffer(Vec<u8>, usize);
    impl std::io::Write for LimitedBuffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.0.len().saturating_add(bytes.len()) > self.1 {
                return Err(std::io::Error::other("Pretty JSON size limit exceeded"));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return (None, None);
    };
    let mut buffer = LimitedBuffer(Vec::new(), max_bytes);
    if serde_json::to_writer_pretty(&mut buffer, &value).is_err() {
        return (None, None);
    }
    let Ok(pretty) = String::from_utf8(buffer.0) else {
        return (None, None);
    };
    let tree = Arc::new(JsonTree::from_value(value));
    (Some(pretty), Some(tree))
}

#[cfg(test)]
fn pretty_json_limited(body: &[u8], max_bytes: usize) -> Option<String> {
    prepare_json_limited(body, max_bytes).0
}

pub fn hex_preview(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::new();
    for (row, chunk) in bytes[..bytes.len().min(4096)].chunks(16).enumerate() {
        let _ = write!(text, "{:08x}  ", row * 16);
        for byte in chunk {
            let _ = write!(text, "{byte:02x} ");
        }
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_binary_and_empty_bodies_without_losing_byte_count() {
        for body in [vec![0, 255, 1], Vec::new()] {
            let mut state = ResponseState::default();
            state.begin("workspace / request.http · test".into());
            state.finish(Ok(HttpResponse {
                status: 200,
                reason: "OK".into(),
                url: "http://localhost".into(),
                elapsed: std::time::Duration::ZERO,
                headers: Vec::new(),
                body: body.clone(),
                pretty_json: None,
                json_tree: None,
            }));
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
        state.finish(Err(anyhow::anyhow!("old error")));
        state.begin("new request".into());
        assert!(state.error.is_none());
        assert!(state.response.is_none());
        assert!(state.pending);
        state.finish(Err(anyhow::anyhow!("connection refused")));
        assert!(!state.pending);
        assert_eq!(state.origin, "new request");
        assert_eq!(state.error.as_deref(), Some("connection refused"));
    }

    #[test]
    fn pretty_json_preserves_member_order_and_large_numbers() {
        let body = br#"{"z":9007199254740993123456789,"a":{"flag":true},"list":[1,2]}"#;
        let pretty = pretty_json(body).unwrap();
        assert!(pretty.starts_with("{\n  \"z\": 9007199254740993123456789,\n  \"a\": {"));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&pretty).unwrap(),
            serde_json::from_slice::<serde_json::Value>(body).unwrap()
        );
        assert_eq!(pretty_json(b"42").as_deref(), Some("42"));
        for invalid in [b"not json".as_slice(), b"{broken", b"", &[255, 0]] {
            assert!(pretty_json(invalid).is_none());
        }
    }

    #[test]
    fn raw_body_and_wire_size_are_retained_with_pretty_json() {
        let body = br#"{"a":1,"b":2}"#.to_vec();
        let mut state = ResponseState::default();
        state.begin("test".into());
        state.finish(Ok(HttpResponse {
            status: 200,
            reason: "OK".into(),
            url: "http://localhost".into(),
            elapsed: std::time::Duration::ZERO,
            headers: Vec::new(),
            pretty_json: pretty_json(&body),
            json_tree: None,
            body: body.clone(),
        }));
        assert_eq!(state.body_text.as_bytes(), body);
        assert_eq!(state.response.as_ref().unwrap().body.len(), body.len());
        assert!(
            state
                .response
                .as_ref()
                .unwrap()
                .pretty_json
                .as_ref()
                .unwrap()
                .contains('\n')
        );
        assert!(!state.raw);
    }

    #[test]
    fn large_pretty_output_and_excessive_json_depth_fall_back_to_raw() {
        assert!(pretty_json_limited(br#"{"a":[1,2,3]}"#, 10).is_none());
        let deep = format!("{}0{}", "[".repeat(130), "]".repeat(130));
        assert!(pretty_json(deep.as_bytes()).is_none());
    }

    #[test]
    fn begin_preserves_tab_and_raw_and_pre_send_error_keeps_previous_response() {
        let mut state = ResponseState::default();
        state.begin("first".into());
        state.finish(Ok(HttpResponse {
            status: 200,
            reason: "OK".into(),
            url: "http://localhost/ok".into(),
            elapsed: std::time::Duration::ZERO,
            headers: vec![("x-ok".into(), "1".into())],
            body: br#"{"ok":true}"#.to_vec(),
            pretty_json: pretty_json(br#"{"ok":true}"#),
            json_tree: None,
        }));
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
            phase: HookPhase::FileBefore,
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
}
