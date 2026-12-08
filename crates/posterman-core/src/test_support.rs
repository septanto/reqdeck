//! Test-only loopback HTTP server. One request per accepted connection, so the
//! recording survives a client that ignores the response.

use anyhow::{Context as _, Result};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::thread::spawn;
use std::time::Duration;

pub struct TestServer {
    pub url: String,
    received: std::sync::mpsc::Receiver<ReceivedRequest>,
}

#[derive(Debug, PartialEq)]
pub struct ReceivedRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl ReceivedRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

impl TestServer {
    pub fn start(
        status: u16,
        content_type: impl Into<String>,
        body: impl Into<String>,
    ) -> Result<Self> {
        Self::start_bytes(status, content_type, body.into().into_bytes())
    }

    /// Serve a raw (possibly binary) response body.
    pub fn start_bytes(
        status: u16,
        content_type: impl Into<String>,
        body: impl Into<Vec<u8>>,
    ) -> Result<Self> {
        let address: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let listener = TcpListener::bind(address).context("binding test server")?;
        let port = listener.local_addr().unwrap().port();
        let (send, received) = std::sync::mpsc::channel();
        let content_type = content_type.into();
        let body: Vec<u8> = body.into();
        spawn(move || {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let _ = record_request(&send, &stream);
            let mut reply = format!(
                "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nX-Test: yes\r\nConnection: close\r\n\r\n",
                reason(status),
                body.len()
            )
            .into_bytes();
            reply.extend_from_slice(&body);
            let _ = write_response(&stream, &reply);
        });
        Ok(Self {
            url: format!("http://127.0.0.1:{port}"),
            received,
        })
    }

    /// Blocks for the next request, matching the one-request-per-connection server.
    #[track_caller]
    pub fn received(&self) -> ReceivedRequest {
        self.received
            .recv_timeout(Duration::from_secs(10))
            .expect("no request reached the test server")
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        404 => "Not Found",
        _ => "Status",
    }
}

fn write_response(stream: &TcpStream, bytes: &[u8]) -> Result<()> {
    let mut stream = stream.try_clone().context("cloning")?;
    stream.write_all(bytes).context("writing response")
}

fn record_request(
    sender: &std::sync::mpsc::Sender<ReceivedRequest>,
    stream: &TcpStream,
) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut reader = BufReader::new(stream.try_clone().context("cloning for reading")?);
    let mut request_line = String::new();
    reader
        .read_line(&mut request_line)
        .context("reading request line")?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut headers = Vec::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).context("reading headers")?;
        if read == 0 || line.trim().is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            content_length = value.trim().parse().unwrap_or(0);
        }
        headers.push((name.trim().to_owned(), value.trim().to_owned()));
    }
    if content_length > 0 {
        let mut body = vec![0; content_length];
        reader.read_exact(&mut body).with_context(|| {
            format!("reading body of {content_length} bytes for {method} {path}")
        })?;
        let received = String::from_utf8_lossy(&body).into_owned();
        sender
            .send(ReceivedRequest {
                method,
                path,
                headers,
                body: received,
            })
            .ok();
    } else {
        sender
            .send(ReceivedRequest {
                method,
                path,
                headers,
                body: String::new(),
            })
            .ok();
    }
    Ok(())
}
