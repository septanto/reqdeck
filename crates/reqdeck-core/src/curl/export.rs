//! Export a ReqDeck [`Request`] as a POSIX shell (`sh`/`bash`/`zsh`) `curl` command.

use super::{CurlExportResult, shell::posix_quote};
use crate::{
    body::{self, MultipartPartContent, PreparedBody, PreparedMultipartPart, PreparedPartContent},
    parser::Request,
};

/// Export `request` as a multiline POSIX shell `curl` command.
///
/// When `prepared_body` is `Some`, it reflects the resolved body plan from
/// [`crate::env::Variables::resolve_request_with_tracking`]. When `None`, the raw
/// `request.body` is inspected for `< path`, `<@ path`, or `multipart/form-data` syntax.
pub fn export_request_as_curl(
    request: &Request,
    prepared_body: Option<&PreparedBody>,
    used_secrets: bool,
) -> CurlExportResult {
    let mut warnings = Vec::new();
    let mut form_flags: Vec<String> = Vec::new();
    let mut body_flag: Option<String> = None;
    let mut omit_content_type = false;

    match prepared_body {
        Some(PreparedBody::BinaryFile { path }) => {
            body_flag = Some(format!(
                "--data-binary {}",
                posix_quote(&format!("@{path}"))
            ));
        }
        Some(PreparedBody::Multipart { boundary: _, parts }) => {
            if let Some(flags) =
                try_export_prepared_multipart(&request.headers, parts, &mut warnings)
            {
                omit_content_type = true;
                form_flags = flags;
            } else {
                warnings.push(
                    "Multipart request uses custom headers or non-form-data media type; body was omitted"
                        .into(),
                );
            }
        }
        Some(PreparedBody::Inline) => {
            body_flag = format_inline_body(request.body.as_deref());
        }
        None => {
            if let Some(boundary) = body::extract_multipart_boundary(&request.headers)
                && let Some(raw_body) = request.body.as_deref()
            {
                if let Ok(parts) = body::parse_multipart_body(raw_body, &boundary)
                    && let Some(flags) =
                        try_export_raw_multipart(&request.headers, &parts, &mut warnings)
                {
                    omit_content_type = true;
                    form_flags = flags;
                } else {
                    body_flag = format_inline_body(Some(raw_body));
                }
            } else if let Some(raw_body) = request.body.as_deref()
                && let Some(directive) = body::parse_whole_body_file_directive(raw_body)
            {
                body_flag = Some(format!(
                    "--data-binary {}",
                    posix_quote(&format!("@{}", directive.path))
                ));
            } else if let Some(raw_body) = request.body.as_deref()
                && body::is_form_urlencoded_content_type(&request.headers)
            {
                let folded = body::fold_form_urlencoded_body(raw_body);
                body_flag = format_inline_body(Some(&folded));
            } else {
                body_flag = format_inline_body(request.body.as_deref());
            }
        }
    }

    let has_body = body_flag.is_some() || !form_flags.is_empty();
    let mut lines = Vec::new();

    let mut first = String::from("curl");
    if request.method.eq_ignore_ascii_case("HEAD") && !has_body {
        first.push_str(" -I");
    } else if !request.method.eq_ignore_ascii_case("GET") || has_body {
        first.push_str(" -X ");
        if request
            .method
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            first.push_str(&request.method);
        } else {
            first.push_str(&posix_quote(&request.method));
        }
    }
    if let Some(version) = &request.version {
        match version.as_str() {
            "HTTP/1.0" => first.push_str(" --http1.0"),
            "HTTP/1.1" => first.push_str(" --http1.1"),
            "HTTP/2" | "HTTP/2.0" => first.push_str(" --http2"),
            _ => {}
        }
    }
    first.push(' ');
    first.push_str(&posix_quote(&request.url));
    lines.push(first);

    for (name, value) in &request.headers {
        if omit_content_type && name.eq_ignore_ascii_case("content-type") {
            continue;
        }
        let header_arg = if value.is_empty() {
            format!("{name};")
        } else {
            format!("{name}: {value}")
        };
        lines.push(format!("-H {}", posix_quote(&header_arg)));
    }

    for flag in form_flags {
        lines.push(flag);
    }

    if let Some(flag) = body_flag {
        lines.push(flag);
    }

    let command = if lines.len() == 1 {
        lines.into_iter().next().unwrap()
    } else {
        let mut out = String::new();
        for (idx, line) in lines.iter().enumerate() {
            if idx == 0 {
                out.push_str(line);
            } else {
                out.push_str(" \\\n  ");
                out.push_str(line);
            }
        }
        out
    };

    CurlExportResult {
        command,
        used_secrets,
        warnings,
    }
}

fn format_inline_body(body: Option<&str>) -> Option<String> {
    let raw = body?;
    let stripped = raw
        .strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(raw);
    if stripped.is_empty() {
        return None;
    }
    let normalized = stripped.replace("\r\n", "\n");
    Some(format!("--data-raw {}", posix_quote(&normalized)))
}

fn is_form_data_content_type(headers: &[(String, String)]) -> bool {
    let Some(ct) = crate::response_format::header_content_type(headers) else {
        return false;
    };
    let media = ct.split(';').next().unwrap_or(ct).trim();
    media.eq_ignore_ascii_case("multipart/form-data")
}

fn try_export_raw_multipart(
    headers: &[(String, String)],
    parts: &[body::MultipartPart],
    warnings: &mut Vec<String>,
) -> Option<Vec<String>> {
    if !is_form_data_content_type(headers) {
        return None;
    }
    let mut flags = Vec::with_capacity(parts.len());
    for part in parts {
        let (name, filename, part_ct) = extract_simple_part_meta(&part.headers)?;
        let flag = match &part.content {
            MultipartPartContent::BinaryFile(path) => {
                format_form_file_flag(&name, path, filename.as_deref(), part_ct.as_deref())
            }
            MultipartPartContent::TemplateFile(path) => {
                format_form_template_flag(&name, path, part_ct.as_deref())
            }
            MultipartPartContent::Text(text) => format_form_text_flag(
                &name,
                text,
                filename.as_deref(),
                part_ct.as_deref(),
                warnings,
            ),
        };
        flags.push(flag);
    }
    Some(flags)
}

fn try_export_prepared_multipart(
    headers: &[(String, String)],
    parts: &[PreparedMultipartPart],
    warnings: &mut Vec<String>,
) -> Option<Vec<String>> {
    if !is_form_data_content_type(headers) {
        return None;
    }
    let mut flags = Vec::with_capacity(parts.len());
    for part in parts {
        let (name, filename, part_ct) = extract_simple_part_meta(&part.headers)?;
        let flag = match &part.content {
            PreparedPartContent::BinaryFile(path) => {
                format_form_file_flag(&name, path, filename.as_deref(), part_ct.as_deref())
            }
            PreparedPartContent::Text(text) => format_form_text_flag(
                &name,
                text,
                filename.as_deref(),
                part_ct.as_deref(),
                warnings,
            ),
        };
        flags.push(flag);
    }
    Some(flags)
}

fn extract_simple_part_meta(
    headers: &[(String, String)],
) -> Option<(String, Option<String>, Option<String>)> {
    let mut disposition: Option<&str> = None;
    let mut content_type: Option<String> = None;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("content-disposition") {
            disposition = Some(v.as_str());
        } else if k.eq_ignore_ascii_case("content-type") {
            content_type = Some(v.clone());
        } else {
            return None;
        }
    }
    let disp = disposition?;
    let mut segments = body::split_content_type_params(disp).into_iter();
    let first = segments.next()?.trim();
    if !first.eq_ignore_ascii_case("form-data") {
        return None;
    }
    let mut name = None;
    let mut filename = None;
    for seg in segments {
        let Some((k, v)) = seg.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let raw_val = v.trim();
        let unquoted = if raw_val.len() >= 2 && raw_val.starts_with('"') && raw_val.ends_with('"') {
            raw_val[1..raw_val.len() - 1].replace("\\\"", "\"")
        } else {
            raw_val.to_owned()
        };
        if key.eq_ignore_ascii_case("name") {
            name = Some(unquoted);
        } else if key.eq_ignore_ascii_case("filename") {
            filename = Some(unquoted);
        }
    }
    let name = name?;
    if name.is_empty() {
        return None;
    }
    Some((name, filename, content_type))
}

fn format_form_file_flag(
    name: &str,
    path: &str,
    filename: Option<&str>,
    content_type: Option<&str>,
) -> String {
    let mut spec = format!("{name}=@{path}");
    if let Some(fn_val) = filename {
        let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
        if fn_val != base {
            spec.push_str(";filename=");
            if fn_val.contains([';', '"', '\\', ' ']) {
                spec.push('"');
                spec.push_str(&fn_val.replace('\\', "\\\\").replace('"', "\\\""));
                spec.push('"');
            } else {
                spec.push_str(fn_val);
            }
        }
    }
    if let Some(ct) = content_type {
        spec.push_str(";type=");
        spec.push_str(ct);
    }
    format!("-F {}", posix_quote(&spec))
}

fn format_form_template_flag(name: &str, path: &str, content_type: Option<&str>) -> String {
    let mut spec = format!("{name}=<{path}");
    if let Some(ct) = content_type {
        spec.push_str(";type=");
        spec.push_str(ct);
    }
    format!("-F {}", posix_quote(&spec))
}

fn format_form_text_flag(
    name: &str,
    text: &str,
    filename: Option<&str>,
    content_type: Option<&str>,
    warnings: &mut Vec<String>,
) -> String {
    if filename.is_some() {
        warnings.push(format!(
            "Multipart text field '{name}' filename attribute was omitted in cURL export"
        ));
    }
    if let Some(ct) = content_type {
        if !text.starts_with(['@', '<']) && !text.contains(';') {
            return format!("-F {}", posix_quote(&format!("{name}={text};type={ct}")));
        }
        warnings.push(format!(
            "Multipart text field '{name}' uses --form-string; Content-Type '{ct}' was omitted"
        ));
    }
    format!("--form-string {}", posix_quote(&format!("{name}={text}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curl::{CurlParseOptions, parse_curl};

    #[test]
    fn exports_get_head_post_empty_header_and_binary_file() {
        let get = Request {
            method: "GET".into(),
            url: "https://example.test/users".into(),
            version: None,
            headers: vec![],
            body: None,
        };
        assert_eq!(
            export_request_as_curl(&get, None, false).command,
            "curl 'https://example.test/users'"
        );

        let head = Request {
            method: "HEAD".into(),
            url: "https://example.test/ping".into(),
            version: Some("HTTP/1.1".into()),
            headers: vec![("X-Empty".into(), String::new())],
            body: None,
        };
        assert_eq!(
            export_request_as_curl(&head, None, false).command,
            "curl -I --http1.1 'https://example.test/ping' \\\n  -H 'X-Empty;'"
        );

        let bin = Request {
            method: "PUT".into(),
            url: "https://example.test/blob".into(),
            version: None,
            headers: vec![("Content-Type".into(), "application/octet-stream".into())],
            body: Some("< ./data.bin\n".into()),
        };
        assert_eq!(
            export_request_as_curl(&bin, None, false).command,
            "curl -X PUT 'https://example.test/blob' \\\n  -H 'Content-Type: application/octet-stream' \\\n  --data-binary '@./data.bin'"
        );
    }

    #[test]
    fn exports_multipart_form_data_as_dash_f_and_falls_back_for_mixed() {
        let mp = Request {
            method: "POST".into(),
            url: "https://example.test/upload".into(),
            version: None,
            headers: vec![(
                "Content-Type".into(),
                "multipart/form-data; boundary=B1".into(),
            )],
            body: Some(
                "--B1\nContent-Disposition: form-data; name=\"note\"\n\n@literal\n--B1\nContent-Disposition: form-data; name=\"file\"; filename=\"pic.png\"\nContent-Type: image/png\n\n< ./pic.png\n--B1--\n"
                    .into(),
            ),
        };
        let exported = export_request_as_curl(&mp, None, false);
        assert!(
            !exported.command.contains("boundary=B1"),
            "{}",
            exported.command
        );
        assert!(
            exported.command.contains("--form-string 'note=@literal'"),
            "{}",
            exported.command
        );
        assert!(
            exported
                .command
                .contains("-F 'file=@./pic.png;type=image/png'"),
            "{}",
            exported.command
        );

        // Round-trips cleanly through parse_curl.
        let parsed = parse_curl(&exported.command, &CurlParseOptions::default()).unwrap();
        assert_eq!(parsed.request.method, "POST");
        assert!(body::extract_multipart_boundary(&parsed.request.headers).is_some());

        // Non-form-data multipart keeps Content-Type and falls back to --data-raw.
        let mixed = Request {
            method: "POST".into(),
            url: "https://example.test/mixed".into(),
            version: None,
            headers: vec![("Content-Type".into(), "multipart/mixed; boundary=M1".into())],
            body: Some("--M1\nContent-Disposition: form-data; name=\"a\"\n\nhi\n--M1--\n".into()),
        };
        let mixed_out = export_request_as_curl(&mixed, None, false);
        assert!(mixed_out.command.contains("multipart/mixed; boundary=M1"));
        assert!(mixed_out.command.contains("--data-raw"));
    }

    #[test]
    fn folds_multiline_form_urlencoded_body_on_template_export() {
        let req = Request {
            method: "POST".into(),
            url: "https://example.test/oauth/token".into(),
            version: None,
            headers: vec![(
                "Content-Type".into(),
                "application/x-www-form-urlencoded".into(),
            )],
            body: Some(
                "grant_type=client_credentials\n  &client_id={{id}}\n\n  &audience={{aud}}".into(),
            ),
        };
        let exported = export_request_as_curl(&req, None, false);
        assert!(
            exported.command.contains(
                "--data-raw 'grant_type=client_credentials&client_id={{id}}&audience={{aud}}'"
            ),
            "{}",
            exported.command
        );
    }

    #[test]
    fn normalizes_crlf_inline_body_and_strips_single_trailing_newline() {
        let req = Request {
            method: "POST".into(),
            url: "https://example.test/items".into(),
            version: None,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: Some("{\r\n  \"a\": \"it's\"\r\n}\r\n".into()),
        };
        let exported = export_request_as_curl(&req, None, false);
        assert_eq!(
            exported.command,
            "curl -X POST 'https://example.test/items' \\\n  -H 'Content-Type: application/json' \\\n  --data-raw '{\n  \"a\": \"it'\\''s\"\n}'"
        );
    }

    #[test]
    fn exports_template_multipart_part_warns_on_dropped_ct_and_handles_quoted_filename() {
        let mp = Request {
            method: "POST".into(),
            url: "https://example.test/upload".into(),
            version: None,
            headers: vec![(
                "Content-Type".into(),
                "multipart/form-data; boundary=B1".into(),
            )],
            body: Some(
                "--B1\nContent-Disposition: form-data; name=\"tpl\"\nContent-Type: application/json\n\n<@ ./tpl.json\n--B1\nContent-Disposition: form-data; name=\"doc\"; filename=\"a;b.txt\"\n\n< ./a.txt\n--B1\nContent-Disposition: form-data; name=\"note\"\nContent-Type: text/plain\n\n@literal\n--B1--\n"
                    .into(),
            ),
        };
        let exported = export_request_as_curl(&mp, None, false);
        assert!(
            exported
                .command
                .contains("-F 'tpl=<./tpl.json;type=application/json'"),
            "{}",
            exported.command
        );
        assert!(
            exported
                .command
                .contains("-F 'doc=@./a.txt;filename=\"a;b.txt\"'"),
            "{}",
            exported.command
        );
        assert!(
            exported
                .warnings
                .iter()
                .any(|w| w.contains("Content-Type 'text/plain' was omitted")),
            "{:?}",
            exported.warnings
        );

        let parsed = parse_curl(&exported.command, &CurlParseOptions::default()).unwrap();
        let boundary = body::extract_multipart_boundary(&parsed.request.headers).unwrap();
        let parts =
            body::parse_multipart_body(parsed.request.body.as_deref().unwrap(), &boundary).unwrap();
        assert!(matches!(
            &parts[0].content,
            MultipartPartContent::TemplateFile(p) if p == "./tpl.json"
        ));
    }
}
