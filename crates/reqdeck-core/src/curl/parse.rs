//! Parse a pasted `curl` command into a ReqDeck [`Request`].

use super::{CurlImportResult, CurlParseOptions, shell::tokenize_shell_command};
use crate::parser::{self, Request};
use anyhow::{Result, bail};
use base64::Engine as _;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use std::collections::BTreeSet;

const DEFAULT_MULTIPART_BOUNDARY: &str = "ReqDeckBoundary";

/// RFC 3986 unreserved characters are left intact; everything else is percent-encoded
/// for `--data-urlencode` and `--url-query`.
const QUERY_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'!')
    .add(b'"')
    .add(b'#')
    .add(b'$')
    .add(b'%')
    .add(b'&')
    .add(b'\'')
    .add(b'(')
    .add(b')')
    .add(b'*')
    .add(b'+')
    .add(b',')
    .add(b'/')
    .add(b':')
    .add(b';')
    .add(b'<')
    .add(b'=')
    .add(b'>')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

#[derive(Clone, Debug)]
struct DataEntry {
    value: String,
    is_file: bool,
    from_json_flag: bool,
}

#[derive(Clone, Debug)]
struct FormPart {
    name: String,
    content: FormPartContent,
    filename: Option<String>,
    content_type: Option<String>,
}

#[derive(Clone, Debug)]
enum FormPartContent {
    Text(String),
    BinaryFile(String),
    TemplateFile(String),
}

#[derive(Default)]
struct ParseState {
    url: Option<String>,
    extra_urls: usize,
    explicit_method: Option<String>,
    head: bool,
    get_mode: bool,
    version: Option<String>,
    headers: Vec<(String, String)>,
    user_agent: Option<String>,
    referer: Option<String>,
    cookie: Option<String>,
    basic_auth: Option<String>,
    bearer_token: Option<String>,
    url_queries: Vec<String>,
    data_entries: Vec<DataEntry>,
    upload_file: Option<String>,
    form_parts: Vec<FormPart>,
    used_json_flag: bool,
    warnings: Vec<String>,
    warned_flags: BTreeSet<String>,
}

impl ParseState {
    fn warn_flag_once(&mut self, flag: &str, message: impl Into<String>) {
        if self.warned_flags.insert(flag.to_owned()) {
            self.warnings.push(message.into());
        }
    }

    fn has_header(&self, name: &str) -> bool {
        self.headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case(name))
    }

    fn push_header(&mut self, raw: &str) {
        if let Some((name, value)) = raw.split_once(':') {
            let clean_name = name.trim();
            let clean_val = value.trim();
            if clean_name.is_empty() {
                self.warnings
                    .push(format!("Skipped malformed header '{raw}'"));
                return;
            }
            if let Some(err) = parser::validate_header_name(clean_name) {
                self.warnings
                    .push(format!("Skipped invalid header '{clean_name}': {err}"));
                return;
            }
            // curl `-H 'Header:'` removes a default header rather than sending an empty value.
            if clean_val.is_empty() {
                return;
            }
            self.headers
                .push((clean_name.to_owned(), clean_val.to_owned()));
        } else if let Some(empty_name) = raw.strip_suffix(';') {
            let clean_name = empty_name.trim();
            if let Some(err) = parser::validate_header_name(clean_name) {
                self.warnings
                    .push(format!("Skipped invalid header '{clean_name}': {err}"));
                return;
            }
            self.headers.push((clean_name.to_owned(), String::new()));
        } else {
            self.warnings
                .push(format!("Skipped malformed header '{raw}'"));
        }
    }

    fn push_url(&mut self, candidate: String) {
        if self.url.is_none() {
            self.url = Some(candidate);
        } else {
            self.extra_urls += 1;
        }
    }

    fn push_data(&mut self, value: String, allow_at_file: bool, from_json_flag: bool) {
        if allow_at_file && let Some(path) = value.strip_prefix('@') {
            if path == "-" {
                self.warnings
                    .push("Skipped stdin body ('@-'); paste the payload inline instead".into());
                return;
            }
            if path.is_empty() {
                self.warnings
                    .push("Skipped empty '@' file reference".into());
                return;
            }
            self.warnings.push(format!(
                "File reference '{path}' was imported as '< {path}' — ensure the path is workspace-relative"
            ));
            self.data_entries.push(DataEntry {
                value: path.to_owned(),
                is_file: true,
                from_json_flag,
            });
            return;
        }
        self.data_entries.push(DataEntry {
            value,
            is_file: false,
            from_json_flag,
        });
    }

    fn push_data_urlencode(&mut self, entry: &str) {
        let encoded = if let Some(rest) = entry.strip_prefix('=') {
            percent_encode_query(rest)
        } else if let Some((name, val)) = entry.split_once('=') {
            format!("{name}={}", percent_encode_query(val))
        } else if entry.contains('@') {
            self.warnings.push(format!(
                "--data-urlencode file reference '{entry}' is not supported automatically"
            ));
            return;
        } else {
            percent_encode_query(entry)
        };
        self.data_entries.push(DataEntry {
            value: encoded,
            is_file: false,
            from_json_flag: false,
        });
    }

    fn push_url_query(&mut self, entry: &str) {
        let encoded = if let Some(raw) = entry.strip_prefix('+') {
            raw.to_owned()
        } else if let Some(rest) = entry.strip_prefix('=') {
            percent_encode_query(rest)
        } else if let Some((name, val)) = entry.split_once('=') {
            format!("{name}={}", percent_encode_query(val))
        } else if entry.contains('@') {
            self.warnings.push(format!(
                "--url-query file reference '{entry}' is not supported automatically"
            ));
            return;
        } else {
            percent_encode_query(entry)
        };
        self.url_queries.push(encoded);
    }

    fn push_form(&mut self, raw: &str, literal_string: bool) {
        let Some((name, rest)) = raw.split_once('=') else {
            self.warnings
                .push(format!("Skipped malformed --form field '{raw}'"));
            return;
        };
        let name = name.trim().to_owned();
        if name.is_empty() {
            self.warnings
                .push(format!("Skipped --form field with empty name '{raw}'"));
            return;
        }

        if literal_string {
            self.form_parts.push(FormPart {
                name,
                content: FormPartContent::Text(rest.to_owned()),
                filename: None,
                content_type: None,
            });
            return;
        }

        let (value_part, filename, content_type) = parse_form_params(rest);
        if let Some(path) = value_part.strip_prefix('@') {
            let clean_path = path.trim().to_owned();
            if !clean_path.is_empty() {
                self.warnings.push(format!(
                    "Multipart file '{clean_path}' was imported as '< {clean_path}' — ensure the path is workspace-relative"
                ));
                let default_name = filename.or_else(|| {
                    clean_path
                        .rsplit(['/', '\\'])
                        .next()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                });
                self.form_parts.push(FormPart {
                    name,
                    content: FormPartContent::BinaryFile(clean_path),
                    filename: default_name,
                    content_type,
                });
            }
        } else if let Some(path) = value_part.strip_prefix('<') {
            let clean_path = path.trim().to_owned();
            if !clean_path.is_empty() {
                self.warnings.push(format!(
                    "Multipart template file '{clean_path}' was imported as '<@ {clean_path}' — ensure the path is workspace-relative"
                ));
                self.form_parts.push(FormPart {
                    name,
                    content: FormPartContent::TemplateFile(clean_path),
                    filename,
                    content_type,
                });
            }
        } else {
            self.form_parts.push(FormPart {
                name,
                content: FormPartContent::Text(value_part.to_owned()),
                filename,
                content_type,
            });
        }
    }
}

fn percent_encode_query(value: &str) -> String {
    utf8_percent_encode(value, QUERY_ENCODE_SET).to_string()
}

fn is_form_param_segment(seg: &str) -> bool {
    seg.split_once('=').is_some_and(|(key, _)| {
        let k = key.trim();
        k.eq_ignore_ascii_case("filename")
            || k.eq_ignore_ascii_case("type")
            || k.eq_ignore_ascii_case("headers")
            || k.eq_ignore_ascii_case("encoder")
    })
}

fn parse_form_params(raw: &str) -> (&str, Option<String>, Option<String>) {
    // Quote-aware split on `;` that only begins metadata at known curl form params
    // (`filename=`, `type=`, `headers=`, `encoder=`) so literal semicolons inside
    // text values and quoted filenames stay intact, and `; charset=...` stays attached to `type=`.
    let segments = crate::body::split_content_type_params(raw);
    let mut main_end = raw.len();
    let mut filename = None;
    let mut content_type: Option<String> = None;
    let mut in_type_param = false;
    let mut offset = 0usize;

    for (idx, seg) in segments.iter().enumerate() {
        let seg_start = offset;
        offset += seg.len() + 1;

        if idx > 0 && is_form_param_segment(seg) {
            if main_end == raw.len() {
                main_end = seg_start - 1;
            }
            in_type_param = false;
            if let Some((k, v)) = seg.split_once('=') {
                let key = k.trim();
                let val = unquote_simple(v.trim());
                if key.eq_ignore_ascii_case("filename") && !val.is_empty() {
                    filename = Some(val);
                } else if key.eq_ignore_ascii_case("type") && !val.is_empty() {
                    content_type = Some(val);
                    in_type_param = true;
                }
            }
        } else if in_type_param && let Some(ct) = content_type.as_mut() {
            ct.push(';');
            ct.push_str(seg);
        }
    }

    (&raw[..main_end], filename, content_type)
}

fn unquote_simple(val: &str) -> String {
    if val.len() >= 2 && val.starts_with('"') && val.ends_with('"') {
        val[1..val.len() - 1].replace("\\\"", "\"")
    } else {
        val.to_owned()
    }
}

/// Parse a pasted `curl` command into a [`CurlImportResult`].
pub fn parse_curl(input: &str, options: &CurlParseOptions) -> Result<CurlImportResult> {
    let shell = tokenize_shell_command(input)?;
    let Some(first) = shell.tokens.first() else {
        bail!("Paste a curl command");
    };
    let basename = first.rsplit(['/', '\\']).next().unwrap_or(first);
    if !basename.eq_ignore_ascii_case("curl") && !basename.eq_ignore_ascii_case("curl.exe") {
        bail!("Paste a curl command starting with 'curl'");
    }

    let mut state = ParseState::default();
    if let Some(op) = shell.truncated_at {
        state.warnings.push(format!(
            "Ignored trailing shell expression starting at '{op}'"
        ));
    }

    let tokens = &shell.tokens;
    let mut i = 1usize;
    let mut after_double_dash = false;

    while i < tokens.len() {
        let token = &tokens[i];
        i += 1;

        if after_double_dash || token == "-" || !token.starts_with('-') {
            state.push_url(token.clone());
            continue;
        }

        if token == "--" {
            after_double_dash = true;
            continue;
        }

        if let Some(long) = token.strip_prefix("--") {
            let (flag, inline_val) = match long.split_once('=') {
                Some((f, v)) => (f, Some(v)),
                None => (long, None),
            };
            parse_long_flag(&mut state, flag, inline_val, tokens, &mut i)?;
        } else {
            parse_short_cluster(&mut state, &token[1..], tokens, &mut i)?;
        }
    }

    finalize_request(state, options)
}

fn next_value<'a>(
    flag: &str,
    inline_val: Option<&'a str>,
    tokens: &'a [String],
    index: &mut usize,
) -> Result<&'a str> {
    if let Some(v) = inline_val {
        return Ok(v);
    }
    let Some(v) = tokens.get(*index) else {
        bail!("Missing value for flag {flag}");
    };
    *index += 1;
    Ok(v.as_str())
}

fn parse_long_flag(
    state: &mut ParseState,
    flag: &str,
    inline_val: Option<&str>,
    tokens: &[String],
    i: &mut usize,
) -> Result<()> {
    match flag {
        "url" => {
            let val = next_value("--url", inline_val, tokens, i)?;
            state.push_url(val.to_owned());
        }
        "request" => {
            let val = next_value("--request", inline_val, tokens, i)?;
            state.explicit_method = Some(val.to_owned());
        }
        "head" => state.head = true,
        "get" => state.get_mode = true,
        "http1.0" => state.version = Some("HTTP/1.0".into()),
        "http1.1" => state.version = Some("HTTP/1.1".into()),
        "http2" | "http2-prior-knowledge" => state.version = Some("HTTP/2".into()),
        "header" => {
            let val = next_value("--header", inline_val, tokens, i)?;
            state.push_header(val);
        }
        "user-agent" => {
            let val = next_value("--user-agent", inline_val, tokens, i)?;
            state.user_agent = Some(val.to_owned());
        }
        "referer" => {
            let val = next_value("--referer", inline_val, tokens, i)?;
            let cleaned = val.strip_suffix(";auto").unwrap_or(val);
            state.referer = Some(cleaned.to_owned());
        }
        "cookie" => {
            let val = next_value("--cookie", inline_val, tokens, i)?;
            if val.contains('=') {
                state.cookie = Some(val.to_owned());
            } else {
                state.warnings.push(format!(
                    "Ignored cookie file '{val}'; inline key=value cookies are supported"
                ));
            }
        }
        "user" => {
            let val = next_value("--user", inline_val, tokens, i)?;
            state.basic_auth = Some(val.to_owned());
        }
        "oauth2-bearer" => {
            let val = next_value("--oauth2-bearer", inline_val, tokens, i)?;
            state.bearer_token = Some(val.to_owned());
        }
        "data" | "data-ascii" | "data-binary" => {
            let name = format!("--{flag}");
            let val = next_value(&name, inline_val, tokens, i)?;
            state.push_data(val.to_owned(), true, false);
        }
        "data-raw" => {
            let val = next_value("--data-raw", inline_val, tokens, i)?;
            state.push_data(val.to_owned(), false, false);
        }
        "data-urlencode" => {
            let val = next_value("--data-urlencode", inline_val, tokens, i)?;
            state.push_data_urlencode(val);
        }
        "url-query" => {
            let val = next_value("--url-query", inline_val, tokens, i)?;
            state.push_url_query(val);
        }
        "json" => {
            let val = next_value("--json", inline_val, tokens, i)?;
            state.used_json_flag = true;
            state.push_data(val.to_owned(), true, true);
        }
        "upload-file" => {
            let val = next_value("--upload-file", inline_val, tokens, i)?;
            if val == "-" {
                state
                    .warnings
                    .push("Skipped stdin upload ('-T -'); paste the payload inline instead".into());
            } else {
                state.warnings.push(format!(
                    "Upload file '{val}' was imported as '< {val}' — ensure the path is workspace-relative"
                ));
                state.upload_file = Some(val.to_owned());
            }
        }
        "form" => {
            let val = next_value("--form", inline_val, tokens, i)?;
            state.push_form(val, false);
        }
        "form-string" => {
            let val = next_value("--form-string", inline_val, tokens, i)?;
            state.push_form(val, true);
        }
        // Silently ignored benign DevTools / CLI flags
        "compressed" | "silent" | "show-error" | "globoff" | "no-buffer" | "no-progress-meter"
        | "fail" | "fail-with-body" | "verbose" | "include" | "raw" | "ipv4" | "ipv6" => {}
        // Behavior-changing flags without arguments
        "insecure" => state.warn_flag_once(
            "insecure",
            "Ignored --insecure (-k); TLS certificate verification remains enabled in ReqDeck",
        ),
        "location" | "location-trusted" => state.warn_flag_once(
            "location",
            "Ignored --location (-L); ReqDeck's default redirect policy applies",
        ),
        // Known value-taking flags to consume cleanly so their value isn't treated as a URL
        "output"
        | "max-time"
        | "connect-timeout"
        | "proxy"
        | "proxy-user"
        | "proxy-header"
        | "cookie-jar"
        | "write-out"
        | "dump-header"
        | "cert"
        | "key"
        | "cacert"
        | "capath"
        | "cert-type"
        | "key-type"
        | "pass"
        | "resolve"
        | "connect-to"
        | "interface"
        | "limit-rate"
        | "retry"
        | "retry-delay"
        | "retry-max-time"
        | "max-redirs"
        | "unix-socket"
        | "abstract-unix-socket"
        | "config"
        | "noproxy"
        | "doh-url"
        | "proto"
        | "proto-redir"
        | "range"
        | "max-filesize"
        | "speed-limit"
        | "speed-time"
        | "keepalive-time"
        | "dns-servers"
        | "ciphers"
        | "tls-max"
        | "pinnedpubkey"
        | "output-dir"
        | "trace"
        | "trace-ascii"
        | "stderr" => {
            let name = format!("--{flag}");
            let _ = next_value(&name, inline_val, tokens, i)?;
            state.warn_flag_once(&name, format!("Ignored unsupported option {name}"));
        }
        other => {
            state.warn_flag_once(
                &format!("--{other}"),
                format!("Ignored unrecognized option --{other}"),
            );
        }
    }
    Ok(())
}

fn parse_short_cluster(
    state: &mut ParseState,
    cluster: &str,
    tokens: &[String],
    i: &mut usize,
) -> Result<()> {
    for (pos, ch) in cluster.char_indices() {
        let rest_inline = || {
            let rest = &cluster[pos + ch.len_utf8()..];
            (!rest.is_empty()).then_some(rest)
        };
        let take_val = |flag: &str, i: &mut usize| -> Result<(&str, bool)> {
            if let Some(inline) = rest_inline() {
                Ok((inline, true))
            } else {
                let v = next_value(flag, None, tokens, i)?;
                Ok((v, false))
            }
        };

        match ch {
            'X' => {
                let (val, consumed_rest) = take_val("-X", i)?;
                state.explicit_method = Some(val.to_owned());
                if consumed_rest {
                    break;
                }
            }
            'H' => {
                let (val, consumed_rest) = take_val("-H", i)?;
                state.push_header(val);
                if consumed_rest {
                    break;
                }
            }
            'd' => {
                let (val, consumed_rest) = take_val("-d", i)?;
                state.push_data(val.to_owned(), true, false);
                if consumed_rest {
                    break;
                }
            }
            'F' => {
                let (val, consumed_rest) = take_val("-F", i)?;
                state.push_form(val, false);
                if consumed_rest {
                    break;
                }
            }
            'u' => {
                let (val, consumed_rest) = take_val("-u", i)?;
                state.basic_auth = Some(val.to_owned());
                if consumed_rest {
                    break;
                }
            }
            'A' => {
                let (val, consumed_rest) = take_val("-A", i)?;
                state.user_agent = Some(val.to_owned());
                if consumed_rest {
                    break;
                }
            }
            'e' => {
                let (val, consumed_rest) = take_val("-e", i)?;
                let cleaned = val.strip_suffix(";auto").unwrap_or(val);
                state.referer = Some(cleaned.to_owned());
                if consumed_rest {
                    break;
                }
            }
            'b' => {
                let (val, consumed_rest) = take_val("-b", i)?;
                if val.contains('=') {
                    state.cookie = Some(val.to_owned());
                } else {
                    state.warnings.push(format!(
                        "Ignored cookie file '{val}'; inline key=value cookies are supported"
                    ));
                }
                if consumed_rest {
                    break;
                }
            }
            'T' => {
                let (val, consumed_rest) = take_val("-T", i)?;
                if val == "-" {
                    state.warnings.push(
                        "Skipped stdin upload ('-T -'); paste the payload inline instead".into(),
                    );
                } else {
                    state.warnings.push(format!(
                        "Upload file '{val}' was imported as '< {val}' — ensure the path is workspace-relative"
                    ));
                    state.upload_file = Some(val.to_owned());
                }
                if consumed_rest {
                    break;
                }
            }
            'I' => state.head = true,
            'G' => state.get_mode = true,
            // Silently ignored DevTools noise flags
            's' | 'S' | 'g' | 'N' | 'f' | 'v' | 'i' | '4' | '6' => {}
            'k' => state.warn_flag_once(
                "insecure",
                "Ignored -k (--insecure); TLS certificate verification remains enabled in ReqDeck",
            ),
            'L' => state.warn_flag_once(
                "location",
                "Ignored -L (--location); ReqDeck's default redirect policy applies",
            ),
            // Value-taking ignored short flags
            'o' | 'm' | 'x' | 'U' | 'c' | 'w' | 'D' | 'E' | 'K' | 'r' | 'Y' | 'y' => {
                let flag_name = format!("-{ch}");
                let (_, consumed_rest) = take_val(&flag_name, i)?;
                state.warn_flag_once(
                    &flag_name,
                    format!("Ignored unsupported option {flag_name}"),
                );
                if consumed_rest {
                    break;
                }
            }
            other => {
                state.warn_flag_once(
                    &format!("-{other}"),
                    format!("Ignored unrecognized option -{other}"),
                );
            }
        }
    }
    Ok(())
}

fn finalize_request(mut state: ParseState, options: &CurlParseOptions) -> Result<CurlImportResult> {
    let Some(mut url) = state.url.take() else {
        bail!("No URL found in curl command");
    };
    if state.extra_urls > 0 {
        state.warnings.push(format!(
            "Ignored {} additional URL argument(s); kept first URL",
            state.extra_urls
        ));
    }
    if let Some(err) = parser::validate_request_url(&url) {
        bail!("{err}");
    }
    if url.chars().any(char::is_control) {
        bail!("URL cannot contain control characters");
    }
    if !url.contains("://") && !url.starts_with("{{") {
        url = format!("http://{url}");
    }

    // Apply -A, -e, -b if explicit header was not supplied.
    if let Some(ua) = state.user_agent.take()
        && !state.has_header("User-Agent")
    {
        state.headers.push(("User-Agent".into(), ua));
    }
    if let Some(referer) = state.referer.take()
        && !state.has_header("Referer")
    {
        state.headers.push(("Referer".into(), referer));
    }
    if let Some(cookie) = state.cookie.take()
        && !state.has_header("Cookie")
    {
        state.headers.push(("Cookie".into(), cookie));
    }

    // Apply -u / --oauth2-bearer auth flags.
    let mut contains_credentials = false;
    if let Some(user_pass) = state.basic_auth.take() {
        contains_credentials = !user_pass.contains("{{");
        if state.has_header("Authorization") {
            state
                .warnings
                .push("Kept explicit Authorization header and ignored -u/--user".into());
        } else {
            if user_pass.contains("{{") {
                state.warnings.push(
                    "Basic auth (-u/--user) contains '{{...}}' placeholders that were base64-encoded literally"
                        .into(),
                );
            }
            let encoded = base64::engine::general_purpose::STANDARD.encode(user_pass.as_bytes());
            state
                .headers
                .push(("Authorization".into(), format!("Basic {encoded}")));
        }
    }
    if let Some(bearer) = state.bearer_token.take() {
        if !bearer.contains("{{") {
            contains_credentials = true;
        }
        if state.has_header("Authorization") {
            state
                .warnings
                .push("Kept explicit Authorization header and ignored --oauth2-bearer".into());
        } else {
            state
                .headers
                .push(("Authorization".into(), format!("Bearer {bearer}")));
        }
    }

    // Append --url-query items and (-G) data entries to URL query string.
    let mut query_parts = std::mem::take(&mut state.url_queries);
    let data_entries = std::mem::take(&mut state.data_entries);
    let body_data_entries: Vec<DataEntry> = if state.get_mode {
        for entry in data_entries {
            if entry.is_file {
                state.warnings.push(format!(
                    "Skipped -G file data '@{}'; inline query values are supported",
                    entry.value
                ));
            } else {
                query_parts.push(entry.value);
            }
        }
        Vec::new()
    } else {
        data_entries
    };

    if !query_parts.is_empty() {
        let (base, fragment) = match url.split_once('#') {
            Some((b, f)) => (b.to_owned(), Some(f.to_owned())),
            None => (url, None),
        };
        let joined = query_parts.join("&");
        let mut rebuilt = if base.contains('?') {
            if base.ends_with('?') || base.ends_with('&') {
                format!("{base}{joined}")
            } else {
                format!("{base}&{joined}")
            }
        } else {
            format!("{base}?{joined}")
        };
        if let Some(frag) = fragment {
            rebuilt.push('#');
            rebuilt.push_str(&frag);
        }
        url = rebuilt;
    }

    // Build body (multipart > upload-file > data entries).
    let has_form = !state.form_parts.is_empty();
    let has_upload = state.upload_file.is_some();
    let has_data = !body_data_entries.is_empty();

    let body: Option<String> = if has_form {
        let boundary = match crate::body::extract_multipart_boundary(&state.headers) {
            Some(existing) => existing,
            None => {
                let fallback = DEFAULT_MULTIPART_BOUNDARY.to_owned();
                if let Some((name, value)) = state
                    .headers
                    .iter_mut()
                    .rev()
                    .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                {
                    let media = value.split(';').next().unwrap_or(value).trim();
                    if media.len() > "multipart/".len()
                        && media[.."multipart/".len()].eq_ignore_ascii_case("multipart/")
                    {
                        let trimmed = value.trim_end().trim_end_matches(';').trim_end();
                        *value = format!("{trimmed}; boundary={fallback}");
                    } else {
                        state.warnings.push(format!(
                            "Replaced non-multipart '{name}: {value}' header with multipart/form-data for -F form fields"
                        ));
                        *value = format!("multipart/form-data; boundary={fallback}");
                    }
                } else {
                    state.headers.push((
                        "Content-Type".into(),
                        format!("multipart/form-data; boundary={fallback}"),
                    ));
                }
                fallback
            }
        };
        Some(render_multipart_body(&boundary, &state.form_parts))
    } else if let Some(upload_path) = state.upload_file {
        Some(format!("< {upload_path}"))
    } else if has_data {
        if state.used_json_flag {
            if !state.has_header("Content-Type") {
                state
                    .headers
                    .push(("Content-Type".into(), "application/json".into()));
            }
            if !state.has_header("Accept") {
                state
                    .headers
                    .push(("Accept".into(), "application/json".into()));
            }
        }
        if body_data_entries.len() == 1 && body_data_entries[0].is_file {
            Some(format!("< {}", body_data_entries[0].value))
        } else {
            let mut combined = String::new();
            let mut skipped_files = false;
            for (idx, entry) in body_data_entries.iter().enumerate() {
                if entry.is_file {
                    skipped_files = true;
                    continue;
                }
                if idx > 0 && !combined.is_empty() {
                    combined.push('&');
                }
                combined.push_str(&entry.value);
            }
            if skipped_files {
                state.warnings.push(
                    "Mixed file and inline -d arguments; kept inline payload parts only".into(),
                );
            }
            if !combined.is_empty()
                && !state.used_json_flag
                && !state.has_header("Content-Type")
                && !body_data_entries.iter().any(|e| e.from_json_flag)
            {
                state.headers.push((
                    "Content-Type".into(),
                    "application/x-www-form-urlencoded".into(),
                ));
            }
            (!combined.is_empty()).then_some(combined)
        }
    } else {
        None
    };

    // Method inference: explicit -X > -I > -G > body/form > -T > GET.
    let method = if let Some(explicit) = state.explicit_method {
        let trimmed = explicit.trim();
        if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
            bail!("Invalid HTTP method '{explicit}'");
        }
        parser::normalize_method(trimmed)
    } else if state.head {
        "HEAD".into()
    } else if state.get_mode {
        "GET".into()
    } else if has_form || has_data {
        "POST".into()
    } else if has_upload {
        "PUT".into()
    } else {
        "GET".into()
    };

    // Pretty-print valid JSON bodies if enabled.
    let body = match body {
        Some(raw) if !has_form && crate::body::parse_whole_body_file_directive(&raw).is_none() => {
            let is_json_ct = crate::response_format::headers_json_content_type(&state.headers);
            let looks_json = is_json_ct == Some(true) || raw.trim_start().starts_with(['{', '[']);
            if options.pretty_json
                && looks_json
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
                && let Ok(pretty) = serde_json::to_string_pretty(&val)
            {
                Some(pretty)
            } else {
                Some(raw)
            }
        }
        other => other,
    };

    if let Some(body_text) = body.as_deref()
        && body_text
            .lines()
            .any(|line| line.trim_start().starts_with("###"))
    {
        state.warnings.push(
            "Request body contains a line starting with '###', which .http treats as a request separator"
                .into(),
        );
    }

    // Detect literal credential headers.
    if !contains_credentials {
        contains_credentials = state.headers.iter().any(|(name, value)| {
            !value.is_empty()
                && !value.contains("{{")
                && matches!(
                    name.to_ascii_lowercase().as_str(),
                    "authorization" | "proxy-authorization" | "cookie" | "x-api-key" | "api-key"
                )
        });
    }

    let (suggested_title, suggested_filename) = derive_title_and_filename(&method, &url);

    Ok(CurlImportResult {
        request: Request {
            method,
            url,
            version: state.version,
            headers: state.headers,
            body,
        },
        suggested_title,
        suggested_filename,
        warnings: state.warnings,
        contains_credentials,
    })
}

fn render_multipart_body(boundary: &str, parts: &[FormPart]) -> String {
    let mut out = String::new();
    for part in parts {
        out.push_str("--");
        out.push_str(boundary);
        out.push('\n');
        let escaped_name = part.name.replace('"', "\\\"");
        if let Some(filename) = &part.filename {
            let escaped_fn = filename.replace('"', "\\\"");
            out.push_str(&format!(
                "Content-Disposition: form-data; name=\"{escaped_name}\"; filename=\"{escaped_fn}\"\n"
            ));
        } else {
            out.push_str(&format!(
                "Content-Disposition: form-data; name=\"{escaped_name}\"\n"
            ));
        }
        if let Some(ct) = &part.content_type {
            out.push_str(&format!("Content-Type: {ct}\n"));
        }
        out.push('\n');
        match &part.content {
            FormPartContent::Text(text) => out.push_str(text),
            FormPartContent::BinaryFile(path) => {
                out.push_str("< ");
                out.push_str(path);
            }
            FormPartContent::TemplateFile(path) => {
                out.push_str("<@ ");
                out.push_str(path);
            }
        }
        out.push('\n');
    }
    out.push_str("--");
    out.push_str(boundary);
    out.push_str("--");
    out
}

fn derive_title_and_filename(method: &str, url: &str) -> (String, String) {
    let without_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let without_query = without_scheme
        .split(['?', '#'])
        .next()
        .unwrap_or(without_scheme);
    let (host, path) = match without_query.find('/') {
        Some(idx) => (&without_query[..idx], &without_query[idx..]),
        None => (without_query, ""),
    };
    let title_target = if !path.is_empty() && path != "/" {
        path
    } else if !host.is_empty() {
        host
    } else {
        url
    };
    let title = format!("{method} {title_target}");

    let last_segment = path
        .split('/')
        .rev()
        .find(|seg| !seg.is_empty() && !seg.contains("{{"));
    let slug_source = last_segment.unwrap_or(host);
    let slug = crate::openapi::slugify(slug_source, "imported");
    (title, format!("{slug}.http"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chrome_devtools_style_curl_with_pretty_json() {
        let cmd = r#"curl 'https://api.example.com/v1/users?active=true' \
  -H 'Accept: application/json' \
  -H 'Authorization: Bearer secret-jwt' \
  -H 'Content-Type: application/json' \
  -H 'Expect:' \
  --data-raw '{"name":"Ada","role":"admin"}' \
  --compressed"#;
        let res = parse_curl(cmd, &CurlParseOptions::default()).unwrap();
        assert_eq!(res.request.method, "POST");
        assert_eq!(
            res.request.url,
            "https://api.example.com/v1/users?active=true"
        );
        assert!(res.contains_credentials);
        assert_eq!(res.suggested_title, "POST /v1/users");
        assert_eq!(res.suggested_filename, "users.http");
        assert_eq!(res.request.headers.len(), 3);
        assert!(res.warnings.is_empty(), "{:?}", res.warnings);
        assert_eq!(
            res.request.body.as_deref(),
            Some("{\n  \"name\": \"Ada\",\n  \"role\": \"admin\"\n}")
        );
    }

    #[test]
    fn handles_combined_short_flags_auth_query_and_json_flag() {
        let res = parse_curl(
            "curl -sSLu alice:s3cr3t -H'X-Empty;' --http2 --json '{\"ok\":true}' https://example.test/check",
            &CurlParseOptions { pretty_json: false },
        )
        .unwrap();
        assert_eq!(res.request.method, "POST");
        assert_eq!(res.request.version.as_deref(), Some("HTTP/2"));
        assert!(res.contains_credentials);
        assert!(
            res.request
                .headers
                .contains(&("X-Empty".into(), String::new()))
        );
        assert!(
            res.request
                .headers
                .contains(&("Content-Type".into(), "application/json".into()))
        );
        assert!(
            res.request
                .headers
                .contains(&("Accept".into(), "application/json".into()))
        );
        let expected_auth = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(b"alice:s3cr3t")
        );
        assert!(
            res.request
                .headers
                .contains(&("Authorization".into(), expected_auth))
        );
        assert!(res.warnings.iter().any(|w| w.contains("-L")));
        assert_eq!(res.request.body.as_deref(), Some(r#"{"ok":true}"#));
    }

    #[test]
    fn handles_get_data_urlencode_url_query_and_form_multipart() {
        let g = parse_curl(
            "curl -G --url-query 'sort=asc' -d 'a=1' --data-urlencode 'q=hello world' https://example.test/search",
            &CurlParseOptions::default(),
        )
        .unwrap();
        assert_eq!(g.request.method, "GET");
        assert_eq!(
            g.request.url,
            "https://example.test/search?sort=asc&a=1&q=hello%20world"
        );
        assert_eq!(g.request.body, None);

        let f = parse_curl(
            "curl -F 'title=Hello' -F 'file=@./pic.png;type=image/png;filename=avatar.png' https://example.test/upload",
            &CurlParseOptions::default(),
        )
        .unwrap();
        assert_eq!(f.request.method, "POST");
        let boundary = crate::body::extract_multipart_boundary(&f.request.headers).unwrap();
        let parts =
            crate::body::parse_multipart_body(f.request.body.as_deref().unwrap(), &boundary)
                .unwrap();
        assert_eq!(parts.len(), 2);
        assert!(matches!(
            &parts[0].content,
            crate::body::MultipartPartContent::Text(t) if t == "Hello"
        ));
        assert!(matches!(
            &parts[1].content,
            crate::body::MultipartPartContent::BinaryFile(p) if p == "./pic.png"
        ));
    }

    #[test]
    fn handles_data_raw_at_literal_binary_file_upload_and_ignored_value_flags() {
        let raw_at = parse_curl(
            "curl -X POST --data-raw '@not-a-file' https://example.test/echo",
            &CurlParseOptions::default(),
        )
        .unwrap();
        assert_eq!(raw_at.request.body.as_deref(), Some("@not-a-file"));
        assert!(raw_at.request.headers.contains(&(
            "Content-Type".into(),
            "application/x-www-form-urlencoded".into()
        )));

        let bin = parse_curl(
            "curl -T ./payload.bin -o /tmp/out.json -m 30 -x http://proxy:8080 https://example.test/put",
            &CurlParseOptions::default(),
        )
        .unwrap();
        assert_eq!(bin.request.method, "PUT");
        assert_eq!(bin.request.url, "https://example.test/put");
        assert_eq!(bin.request.body.as_deref(), Some("< ./payload.bin"));
    }

    #[test]
    fn warns_on_separator_in_text_body_and_handles_template_headers() {
        let res = parse_curl(
            "curl -H 'Authorization: Bearer {{token}}' --data-raw '### fake' https://example.test/x",
            &CurlParseOptions::default(),
        )
        .unwrap();
        assert!(!res.contains_credentials);
        assert!(res.warnings.iter().any(|w| w.contains("###")));

        // JSON-like body with template var and multipart text field also trigger ### warning.
        let json_like = parse_curl(
            "curl -H 'Content-Type: application/json' --data-raw '{\"a\":\"{{v}}\"}\n### fake' https://example.test/x",
            &CurlParseOptions { pretty_json: false },
        )
        .unwrap();
        assert!(json_like.warnings.iter().any(|w| w.contains("###")));

        let mp = parse_curl(
            "curl -F 'note=hello\n### fake' https://example.test/x",
            &CurlParseOptions::default(),
        )
        .unwrap();
        assert!(mp.warnings.iter().any(|w| w.contains("###")));

        // Templated --oauth2-bearer is not flagged as literal credentials;
        // templated -u warns because base64 encodes the placeholder text literally.
        let tpl_u = parse_curl(
            "curl -u '{{user}}:{{pass}}' https://example.test/x",
            &CurlParseOptions::default(),
        )
        .unwrap();
        assert!(tpl_u.warnings.iter().any(|w| w.contains("base64-encoded")));
        let tpl_b = parse_curl(
            "curl --oauth2-bearer '{{token}}' https://example.test/x",
            &CurlParseOptions::default(),
        )
        .unwrap();
        assert!(!tpl_b.contains_credentials);
    }

    #[test]
    fn handles_multipart_header_without_boundary_and_quoted_or_parameterized_form_metadata() {
        let no_boundary = parse_curl(
            "curl -H 'Content-Type: multipart/form-data' -F 'a=1' https://example.test/up",
            &CurlParseOptions::default(),
        )
        .unwrap();
        let boundary =
            crate::body::extract_multipart_boundary(&no_boundary.request.headers).unwrap();
        assert_eq!(boundary, DEFAULT_MULTIPART_BOUNDARY);
        assert_eq!(no_boundary.request.headers.len(), 1);

        let wrong_ct = parse_curl(
            "curl -H 'Content-Type: application/json' -F 'a=1' https://example.test/up",
            &CurlParseOptions::default(),
        )
        .unwrap();
        assert!(crate::body::extract_multipart_boundary(&wrong_ct.request.headers).is_some());
        assert!(wrong_ct.warnings.iter().any(|w| w.contains("Replaced")));

        let rich_form = parse_curl(
            "curl -F 'file=@a.txt;filename=\"a;b.txt\";type=text/plain; charset=utf-8' https://example.test/up",
            &CurlParseOptions::default(),
        )
        .unwrap();
        let body = rich_form.request.body.as_deref().unwrap();
        assert!(body.contains("filename=\"a;b.txt\""), "{body}");
        assert!(
            body.contains("Content-Type: text/plain; charset=utf-8"),
            "{body}"
        );
    }

    #[test]
    fn rejects_non_curl_missing_url_and_invalid_method_or_url() {
        assert!(parse_curl("wget https://example.test", &CurlParseOptions::default()).is_err());
        assert!(parse_curl("curl -X POST", &CurlParseOptions::default()).is_err());
        assert!(
            parse_curl(
                "curl -X '' https://example.test",
                &CurlParseOptions::default()
            )
            .is_err()
        );
        assert!(
            parse_curl(
                "curl -X 'GET POST' https://example.test",
                &CurlParseOptions::default()
            )
            .is_err()
        );
        assert!(
            parse_curl(
                "curl 'https://example.test/foo bar'",
                &CurlParseOptions::default()
            )
            .is_err()
        );
    }

    #[test]
    fn deduplicates_short_and_long_warning_aliases() {
        let parsed = parse_curl(
            "curl -k --insecure -L --location https://example.test",
            &CurlParseOptions::default(),
        )
        .unwrap();
        assert_eq!(parsed.warnings.len(), 2, "{:?}", parsed.warnings);
    }
}
