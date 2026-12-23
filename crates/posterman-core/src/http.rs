use crate::{
    json_tree::JsonTree,
    parser::Request,
    response::PreparedBody,
    response_format::{ResponseFormat, header_content_type, header_format},
};
use anyhow::{Context, Result, bail};
use reqwest::{
    Method, Url, Version,
    blocking::Client,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use std::{
    io::Read,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
pub const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

fn shared_client() -> Result<&'static Client> {
    static CLIENT: OnceLock<std::result::Result<Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            // Redirects are returned rather than followed: never silently resend credentials or
            // change POST into GET. Cookies are not persisted between requests.
            Client::builder()
                .user_agent(concat!("posterman/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(CONNECT_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(|error| anyhow::anyhow!("Could not build HTTP client: {error}"))
}

#[derive(Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub reason: String,
    pub url: String,
    pub elapsed: Duration,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub pretty_json: Option<String>,
    pub json_tree: Option<Arc<JsonTree>>,
    /// Detected body format, used to pick the response renderer.
    pub format: ResponseFormat,
    /// Prepared inspection artifacts for non-JSON formats (markup, YAML, CSV, SSE).
    pub prepared: Option<PreparedBody>,
}

/// Execute an already-resolved HTTP request synchronously on the calling worker thread,
/// materializing any `< path` binary file or multipart [`crate::body::PreparedBody`] right
/// before sending, and checking `cancel` before sending and between response body chunks.
pub(crate) fn execute_prepared(
    request: &Request,
    prepared_body: &crate::body::PreparedBody,
    workspace_root: &std::path::Path,
    file_path: &std::path::Path,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<HttpResponse> {
    if cancel.load(Ordering::Relaxed) {
        bail!("Request cancelled");
    }
    if let crate::body::PreparedBody::Multipart { boundary, .. } = prepared_body {
        let mut content_types = request
            .headers
            .iter()
            .filter(|(name, _)| name.trim().eq_ignore_ascii_case("content-type"));
        if content_types.next().is_none() {
            bail!(
                "Multipart request is missing its Content-Type header (expected boundary '{boundary}')"
            );
        }
        if content_types.next().is_some() {
            bail!(
                "Multipart request has multiple Content-Type headers; keep a single Content-Type with boundary '{boundary}'"
            );
        }
        match crate::body::extract_multipart_boundary(&request.headers) {
            Some(actual) if actual == *boundary => {}
            Some(actual) => bail!(
                "Multipart Content-Type boundary '{actual}' does not match prepared body boundary '{boundary}'"
            ),
            None => bail!(
                "Multipart Content-Type header was changed without replacing the request body (expected boundary '{boundary}')"
            ),
        }
    }
    let wire_body = crate::body::materialize_wire_body(
        request.body.as_deref(),
        prepared_body,
        workspace_root,
        file_path,
    )?;
    execute_inner(request, wire_body, timeout, false, Some(cancel))
}

#[cfg(test)]
pub(crate) fn execute_resolved(
    request: &Request,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<HttpResponse> {
    let wire_body = request.body.as_ref().map(|body| body.as_bytes().to_vec());
    execute_inner(request, wire_body, timeout, false, Some(cancel))
}

#[cfg(test)]
fn execute(request: &Request, timeout: Duration) -> Result<HttpResponse> {
    let wire_body = request.body.as_ref().map(|body| body.as_bytes().to_vec());
    execute_inner(request, wire_body, timeout, true, None)
}

fn execute_inner(
    request: &Request,
    wire_body: Option<Vec<u8>>,
    timeout: Duration,
    reject_placeholders: bool,
    cancel: Option<&AtomicBool>,
) -> Result<HttpResponse> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        bail!("Request cancelled");
    }
    if reject_placeholders
        && (request.method.contains("{{")
            || request.url.contains("{{")
            || request
                .headers
                .iter()
                .any(|(name, value)| name.contains("{{") || value.contains("{{"))
            || request
                .body
                .as_ref()
                .is_some_and(|body| body.contains("{{")))
    {
        bail!("Request contains unresolved variable placeholders");
    }
    let method = Method::from_bytes(request.method.as_bytes()).context("Invalid HTTP method")?;
    let url =
        Url::parse(&request.url).context("Invalid URL; use an absolute http:// or https:// URL")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        bail!("Only absolute http:// and https:// URLs are supported");
    }
    let mut headers = HeaderMap::new();
    for (name, value) in &request.headers {
        headers.append(
            HeaderName::from_bytes(name.as_bytes()).context("Invalid header name")?,
            HeaderValue::from_str(value).context("Invalid header value")?,
        );
    }
    let client = shared_client()?;
    let mut builder = client
        .request(method, url)
        .headers(headers)
        .timeout(timeout);
    if let Some(version) = &request.version {
        builder = builder.version(match version.as_str() {
            "HTTP/1.0" => Version::HTTP_10,
            "HTTP/1.1" => Version::HTTP_11,
            "HTTP/2" | "HTTP/2.0" => Version::HTTP_2,
            _ => bail!("Unsupported HTTP version: {version}"),
        });
    }
    if let Some(body) = wire_body {
        builder = builder.body(body);
    }
    let started = Instant::now();
    let mut response = builder
        .send()
        .map_err(reqwest::Error::without_url)
        .context("Request failed")?;
    let status = response.status();
    let url = response.url().to_string();
    let headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.to_string(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            )
        })
        .collect();
    let mut body = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            bail!("Request cancelled");
        }
        let read = response
            .read(&mut buf)
            .context("Could not read response body")?;
        if read == 0 {
            break;
        }
        if (body.len() + read) as u64 > MAX_RESPONSE_BYTES {
            bail!("Response exceeds the 16 MiB limit");
        }
        body.extend_from_slice(&buf[..read]);
    }
    let elapsed = started.elapsed();
    // Prepare inspection artifacts once on the HTTP worker: JSON is parsed for both
    // pretty-print copy and the foldable tree, other formats get their own renderers.
    let declared = header_format(&headers);
    let (pretty_json, json_tree) = match declared {
        None | Some(ResponseFormat::Json) => crate::response::prepare_json(&body),
        Some(_) => (None, None),
    };
    let format = crate::response::resolve_format(&headers, &body, json_tree.is_some());
    let prepared = crate::response::prepare_body(format, &body, header_content_type(&headers));
    Ok(HttpResponse {
        status: status.as_u16(),
        reason: status.canonical_reason().unwrap_or("").into(),
        url,
        elapsed,
        headers,
        body,
        pretty_json,
        json_tree,
        format,
        prepared,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
    };

    fn serve(reply: Vec<u8>, delay: Duration) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/test", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut captured = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert_ne!(
                    reader.read_line(&mut line).unwrap(),
                    0,
                    "Client closed before sending headers"
                );
                captured.push_str(&line);
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            captured.push_str(&String::from_utf8_lossy(&body));
            thread::sleep(delay);
            let _ = stream.write_all(&reply);
            captured
        });
        (url, worker)
    }

    fn request(url: String) -> Request {
        Request {
            method: "GET".into(),
            url,
            version: None,
            headers: Vec::new(),
            body: None,
        }
    }

    #[test]
    fn transport_errors_do_not_leak_url_secrets() {
        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let request = request(format!(
            "http://user:pw-secret@127.0.0.1:{port}/p?api_key=query-secret"
        ));
        let err = execute(&request, Duration::from_secs(2)).unwrap_err();
        let text = format!("{err:#} {err:?}");
        assert!(!text.contains("query-secret"), "{text}");
        assert!(!text.contains("pw-secret"), "{text}");
    }

    #[test]
    fn sends_post_headers_and_body_and_keeps_error_responses() {
        let (url, server) = serve(b"HTTP/1.1 422 Unprocessable Entity\r\nContent-Length: 4\r\nX-Test: first\r\nX-Test: second\r\nConnection: close\r\n\r\noops".to_vec(), Duration::ZERO);
        let mut request = request(url);
        request.method = "POST".into();
        request
            .headers
            .push(("Content-Type".into(), "text/plain".into()));
        request.body = Some("hello\n".into());
        let response = execute(&request, Duration::from_secs(5)).unwrap();
        assert_eq!(response.status, 422);
        assert_eq!(response.body, b"oops");
        assert_eq!(
            response
                .headers
                .iter()
                .filter(|(name, _)| name == "x-test")
                .count(),
            2
        );
        let captured = server.join().unwrap();
        assert!(captured.starts_with("POST /test HTTP/1.1\r\n"));
        assert!(captured.contains("content-type: text/plain\r\n"));
        assert!(captured.ends_with("\r\n\r\nhello\n"));
    }

    #[test]
    fn displays_redirect_without_following_it() {
        let (url, server) = serve(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/never\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(), Duration::ZERO);
        assert_eq!(
            execute(&request(url), Duration::from_secs(5))
                .unwrap()
                .status,
            302
        );
        server.join().unwrap();
    }

    #[test]
    fn times_out_instead_of_hanging() {
        let (url, server) = serve(
            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec(),
            Duration::from_millis(200),
        );
        assert!(execute(&request(url), Duration::from_millis(50)).is_err());
        server.join().unwrap();
    }

    #[test]
    fn rejects_invalid_requests_before_network_access() {
        for url in [
            "file:///tmp/secret",
            "/relative",
            "http://{{baseUrl}}/users",
        ] {
            assert!(execute(&request(url.into()), Duration::from_secs(1)).is_err());
        }
        let mut invalid = request("http://127.0.0.1:1".into());
        invalid.headers.push(("Bad Header".into(), "value".into()));
        assert!(
            format!(
                "{:#}",
                execute(&invalid, Duration::from_secs(1)).unwrap_err()
            )
            .contains("Invalid header name")
        );
    }

    #[test]
    fn handles_empty_and_binary_responses() {
        for body in [Vec::new(), vec![0, 255, 1]] {
            let mut reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            reply.extend_from_slice(&body);
            let (url, server) = serve(reply, Duration::ZERO);
            assert_eq!(
                execute(&request(url), Duration::from_secs(5)).unwrap().body,
                body
            );
            server.join().unwrap();
        }
    }

    #[test]
    fn reports_truncated_response_body() {
        let (url, server) = serve(
            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nshort".to_vec(),
            Duration::ZERO,
        );
        let error = execute(&request(url), Duration::from_secs(5)).unwrap_err();
        assert!(format!("{error:#}").contains("Could not read response body"));
        server.join().unwrap();
    }

    #[test]
    fn bounds_response_body_memory() {
        let mut reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            MAX_RESPONSE_BYTES + 1
        )
        .into_bytes();
        reply.resize(reply.len() + MAX_RESPONSE_BYTES as usize + 1, b'x');
        let (url, server) = serve(reply, Duration::ZERO);
        let error = execute(&request(url), Duration::from_secs(5)).unwrap_err();
        assert!(format!("{error:#}").contains("16 MiB limit"));
        server.join().unwrap();
    }

    fn user_agent_values(captured: &str) -> Vec<&str> {
        captured
            .lines()
            .take_while(|line| !line.is_empty())
            .filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("user-agent")
                    .then_some(value.trim())
            })
            .collect()
    }

    #[test]
    fn sends_default_user_agent_unless_the_request_sets_one() {
        let (url, server) = serve(
            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            Duration::ZERO,
        );
        execute(&request(url), Duration::from_secs(5)).unwrap();
        let captured = server.join().unwrap();
        assert_eq!(
            user_agent_values(&captured),
            [concat!("posterman/", env!("CARGO_PKG_VERSION"))]
        );

        let (url, server) = serve(
            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            Duration::ZERO,
        );
        let mut custom = request(url);
        custom
            .headers
            .push(("User-Agent".into(), "custom-agent".into()));
        execute(&custom, Duration::from_secs(5)).unwrap();
        assert_eq!(user_agent_values(&server.join().unwrap()), ["custom-agent"]);
    }

    #[test]
    fn worker_prepares_json_view_but_preserves_original_response_bytes() {
        let body = br#"{"z":1,"a":2}"#;
        let mut reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        reply.extend_from_slice(body);
        let (url, server) = serve(reply, Duration::ZERO);
        let response = execute(&request(url), Duration::from_secs(5)).unwrap();
        assert_eq!(response.body, body);
        assert_eq!(
            response.pretty_json.as_deref(),
            Some("{\n  \"z\": 1,\n  \"a\": 2\n}")
        );
        assert!(response.json_tree.is_some());
        assert_eq!(response.json_tree.as_ref().unwrap().total_lines(), 4);
        server.join().unwrap();
    }

    #[test]
    fn worker_prepares_non_json_formats_and_reports_the_detected_format() {
        let body = b"<root><a>1</a></root>";
        let mut reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        reply.extend_from_slice(body);
        let (url, server) = serve(reply, Duration::ZERO);
        let response = execute(&request(url), Duration::from_secs(5)).unwrap();
        assert_eq!(response.format, ResponseFormat::Xml);
        assert_eq!(response.body, body);
        assert!(response.json_tree.is_none());
        let Some(crate::response::PreparedBody::Markup(document)) = &response.prepared else {
            panic!("expected prepared markup, got {:?}", response.prepared);
        };
        assert_eq!(document.text, "<root>\n  <a>1</a>\n</root>");
        server.join().unwrap();
    }

    #[test]
    fn worker_keeps_json_preparation_for_undeclared_json_bodies() {
        let body = br#"{"a":1}"#;
        let mut reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        reply.extend_from_slice(body);
        let (url, server) = serve(reply, Duration::ZERO);
        let response = execute(&request(url), Duration::from_secs(5)).unwrap();
        assert_eq!(response.format, ResponseFormat::Json);
        assert!(response.json_tree.is_some());
        assert!(response.prepared.is_none());
        server.join().unwrap();
    }

    #[test]
    fn execute_resolved_allows_literal_braces_in_body_and_headers() {
        let (url, server) = serve(
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
            Duration::ZERO,
        );
        let mut req = request(url);
        req.method = "POST".into();
        req.headers.push(("X-Token".into(), "{{literal}}".into()));
        req.body = Some("payload {{kept}}".into());
        // Raw execute still rejects unresolved-looking placeholders.
        assert!(execute(&req, Duration::from_secs(5)).is_err());
        // Resolved execute delivers literal `{{` values (e.g. from cached `# @name` responses).
        let cancel = AtomicBool::new(false);
        let response = execute_resolved(&req, Duration::from_secs(5), &cancel).unwrap();
        assert_eq!(response.status, 200);
        let captured = server.join().unwrap();
        assert!(captured.contains("x-token: {{literal}}\r\n"));
        assert!(captured.ends_with("\r\n\r\npayload {{kept}}"));
    }

    #[test]
    fn execute_resolved_cancels_during_slow_body_download() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/slow", listener.local_addr().unwrap());
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_server = Arc::clone(&cancel);
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 10000\r\nConnection: close\r\n\r\nfirst-chunk",
            );
            let _ = stream.flush();
            thread::sleep(Duration::from_millis(30));
            cancel_server.store(true, Ordering::Relaxed);
            // Drip another small chunk so read() wakes up and sees `cancel` before timeout.
            let _ = stream.write_all(b"second-chunk");
            let _ = stream.flush();
            thread::sleep(Duration::from_millis(200));
        });

        let started = Instant::now();
        let err = execute_resolved(&request(url), Duration::from_secs(5), &cancel).unwrap_err();
        assert!(format!("{err:#}").contains("cancelled"), "err={err:#}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "expected prompt cancellation, took {:?}",
            started.elapsed()
        );
        server.join().unwrap();
    }

    #[test]
    fn execute_prepared_rejects_mismatched_multipart_content_type_before_sending() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let prepared_body = crate::body::PreparedBody::Multipart {
            boundary: "B1".into(),
            parts: vec![crate::body::PreparedMultipartPart {
                headers: vec![("Content-Disposition".into(), "form-data; name=\"a\"".into())],
                content: crate::body::PreparedPartContent::Text("val".into()),
            }],
        };

        struct Case<'a> {
            label: &'a str,
            headers: &'a [(&'a str, &'a str)],
            expected_msg: &'a str,
        }
        let cases = [
            Case {
                label: "missing",
                headers: &[],
                expected_msg: "missing its Content-Type header",
            },
            Case {
                label: "non-multipart",
                headers: &[("Content-Type", "application/json")],
                expected_msg: "was changed without replacing",
            },
            Case {
                label: "wrong-boundary",
                headers: &[("Content-Type", "multipart/form-data; boundary=OTHER")],
                expected_msg: "does not match prepared body boundary 'B1'",
            },
            Case {
                label: "duplicate-ct",
                headers: &[
                    ("Content-Type", "multipart/form-data; boundary=B1"),
                    ("Content-Type", "text/plain"),
                ],
                expected_msg: "multiple Content-Type headers",
            },
            Case {
                label: "duplicate-ct-with-whitespace",
                headers: &[
                    (" Content-Type ", "multipart/form-data; boundary=B1"),
                    ("Content-Type", "text/plain"),
                ],
                expected_msg: "multiple Content-Type headers",
            },
            Case {
                label: "single-ct-with-whitespace-reaches-header-validation",
                headers: &[(" Content-Type ", "multipart/form-data; boundary=B1")],
                expected_msg: "Invalid header name",
            },
        ];

        for Case {
            label,
            headers,
            expected_msg,
        } in cases
        {
            let mut req = request("http://127.0.0.1:1/never-sent".into());
            req.method = "POST".into();
            req.headers = headers
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect();
            let err = execute_prepared(
                &req,
                &prepared_body,
                dir.path(),
                std::path::Path::new("upload.http"),
                Duration::from_secs(1),
                &cancel,
            )
            .unwrap_err();
            assert!(
                format!("{err:#}").contains(expected_msg),
                "case {label}: expected '{expected_msg}', got: {err:#}"
            );
        }
    }
}
