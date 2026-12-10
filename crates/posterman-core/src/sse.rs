//! `text/event-stream` response bodies parsed into discrete events.
//!
//! Parsing follows the WHATWG event-stream rules (field lines, `:` comment lines,
//! blank-line dispatch, `\r\n`/`\n` line endings) with two inspection-friendly
//! relaxations: comment-only blocks and field-only blocks without `data` are kept
//! as entries instead of being dropped, and the final event is flushed at EOF.

/// Upper bound on parsed body size; larger bodies stay raw.
pub const MAX_SSE_BYTES: usize = 8 * 1024 * 1024;
/// Upper bound on events kept for display.
pub const MAX_SSE_EVENTS: usize = 10_000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SseEvent {
    /// `event:` field name, defaulting to `message` when absent.
    pub event: Option<String>,
    /// `data:` payload; multiple data lines are joined with `\n`.
    pub data: String,
    pub id: Option<String>,
    pub retry: Option<u64>,
    /// Comment lines (`: …`) that preceded this event.
    pub comments: Vec<String>,
}

impl SseEvent {
    /// Whether the entry only carries comments (a keep-alive or note).
    pub fn is_comment_only(&self) -> bool {
        self.data.is_empty()
            && self.event.is_none()
            && self.id.is_none()
            && self.retry.is_none()
            && !self.comments.is_empty()
    }

    /// Whether any field of this event contains `query` (ASCII case-insensitive).
    pub fn matches_query(&self, query: &str) -> bool {
        use crate::json_tree::contains_ascii_case_insensitive;
        contains_ascii_case_insensitive(self.data.as_str(), query)
            || self
                .event
                .as_deref()
                .is_some_and(|name| contains_ascii_case_insensitive(name, query))
            || self
                .id
                .as_deref()
                .is_some_and(|id| contains_ascii_case_insensitive(id, query))
            || self
                .comments
                .iter()
                .any(|comment| contains_ascii_case_insensitive(comment, query))
    }

    /// Event name for display, applying the `message` default.
    pub fn display_name(&self) -> &str {
        self.event.as_deref().unwrap_or("message")
    }

    /// The `data` payload when it looks like a JSON container.
    pub fn json_data(&self) -> Option<&str> {
        let trimmed = self.data.trim();
        (trimmed.starts_with('{') || trimmed.starts_with('[')).then_some(trimmed)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SseStream {
    pub events: Vec<SseEvent>,
    /// Events beyond [`MAX_SSE_EVENTS`] were dropped.
    pub truncated: bool,
}

#[derive(Default)]
struct Pending {
    event: Option<String>,
    data: String,
    has_data: bool,
    id: Option<String>,
    retry: Option<u64>,
    comments: Vec<String>,
}

impl Pending {
    fn is_empty(&self) -> bool {
        self.event.is_none()
            && !self.has_data
            && self.id.is_none()
            && self.retry.is_none()
            && self.comments.is_empty()
    }

    fn take(&mut self) -> SseEvent {
        self.has_data = false;
        SseEvent {
            event: self.event.take(),
            data: std::mem::take(&mut self.data),
            id: self.id.take(),
            retry: self.retry.take(),
            comments: std::mem::take(&mut self.comments),
        }
    }
}

/// Parse an event-stream body.
///
/// Returns `None` for empty or oversized input so callers can fall back to raw text.
pub fn parse_sse(text: &str) -> Option<SseStream> {
    let text = crate::strip_utf8_bom(text);
    if text.trim().is_empty() || text.len() > MAX_SSE_BYTES {
        return None;
    }
    let mut stream = SseStream::default();
    let mut pending = Pending::default();
    for raw_line in text.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            dispatch(&mut stream, &mut pending);
            continue;
        }
        if let Some(comment) = line.strip_prefix(':') {
            pending
                .comments
                .push(comment.strip_prefix(' ').unwrap_or(comment).to_owned());
            continue;
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line, ""),
        };
        match field {
            "event" => pending.event = Some(value.to_owned()),
            "data" => {
                if pending.has_data {
                    pending.data.push('\n');
                }
                pending.has_data = true;
                pending.data.push_str(value);
            }
            "id" if !value.contains('\0') => pending.id = Some(value.to_owned()),
            "retry" if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) => {
                pending.retry = value.parse().ok();
            }
            _ => {}
        }
        if stream.truncated {
            break;
        }
    }
    if !pending.is_empty() {
        dispatch(&mut stream, &mut pending);
    }
    if stream.events.is_empty() {
        return None;
    }
    Some(stream)
}

fn dispatch(stream: &mut SseStream, pending: &mut Pending) {
    if pending.is_empty() {
        return;
    }
    if stream.events.len() >= MAX_SSE_EVENTS {
        stream.truncated = true;
        *pending = Pending::default();
        return;
    }
    let event = pending.take();
    stream.events.push(event);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fields_comments_and_multiple_data_lines() {
        let text = concat!(
            ": keep-alive\n",
            "event: update\n",
            "id: 42\n",
            "retry: 1500\n",
            "data: first\n",
            "data: second\n",
            "\n",
            "data: {\"a\": 1}\n",
            "\n",
        );
        let stream = parse_sse(text).expect("stream");
        assert!(!stream.truncated);
        assert_eq!(stream.events.len(), 2);

        let first = &stream.events[0];
        assert_eq!(first.event.as_deref(), Some("update"));
        assert_eq!(first.id.as_deref(), Some("42"));
        assert_eq!(first.retry, Some(1500));
        assert_eq!(first.data, "first\nsecond");
        assert_eq!(first.comments, ["keep-alive"]);
        assert_eq!(first.display_name(), "update");
        assert!(first.json_data().is_none());

        let second = &stream.events[1];
        assert_eq!(second.event, None);
        assert_eq!(second.display_name(), "message");
        assert_eq!(second.json_data(), Some("{\"a\": 1}"));
        assert!(second.comments.is_empty());
    }

    #[test]
    fn keeps_comment_only_and_field_only_entries_and_flushes_at_eof() {
        let text = ": note\n\nid: 7\n\ndata: last";
        let stream = parse_sse(text).expect("stream");
        assert_eq!(stream.events.len(), 3);
        assert!(stream.events[0].is_comment_only());
        assert_eq!(stream.events[0].comments, ["note"]);
        assert_eq!(stream.events[1].id.as_deref(), Some("7"));
        assert!(stream.events[1].data.is_empty());
        assert_eq!(stream.events[2].data, "last");
    }

    #[test]
    fn handles_crlf_missing_colons_and_ignored_fields() {
        let text = "data:one\r\ndata\r\nunknown: x\r\nfoo\r\n\r\n";
        let stream = parse_sse(text).expect("stream");
        assert_eq!(stream.events.len(), 1);
        // A single leading space is stripped; `data` without a colon appends nothing.
        assert_eq!(stream.events[0].data, "one\n");
    }

    #[test]
    fn rejects_invalid_retry_and_id_values() {
        let text = "retry: soon\nretry: 250\nid: bad\0id\nid: ok\ndata: x\n\n";
        let stream = parse_sse(text).expect("stream");
        assert_eq!(stream.events[0].retry, Some(250));
        assert_eq!(stream.events[0].id.as_deref(), Some("ok"));
    }

    #[test]
    fn empty_oversized_and_unparseable_input_returns_none() {
        assert!(parse_sse("").is_none());
        assert!(parse_sse("   \n\n").is_none());
        let huge = "data: y\n\n".repeat(MAX_SSE_BYTES / 8);
        assert!(huge.len() > MAX_SSE_BYTES);
        assert!(parse_sse(&huge).is_none());
    }

    #[test]
    fn strips_leading_utf8_bom_before_parsing_first_event() {
        let stream = parse_sse("\u{feff}data: hello\n\n").expect("stream");
        assert_eq!(stream.events.len(), 1);
        assert_eq!(stream.events[0].data, "hello");
    }

    #[test]
    fn enforces_the_event_limit() {
        let text = "data: x\n\n".repeat(MAX_SSE_EVENTS + 5);
        let stream = parse_sse(&text).expect("stream");
        assert_eq!(stream.events.len(), MAX_SSE_EVENTS);
        assert!(stream.truncated);
    }
}
