//! Detection of the HTTP response body format from `Content-Type` and, when the
//! header is missing or unknown, from the leading bytes of the body itself.
//!
//! Detection never rewrites the body: it only decides which renderer the response
//! panel should use. Unknown or ambiguous bodies stay [`ResponseFormat::Plain`].

/// Raster/vector image formats with an inline preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Webp,
    Svg,
}

impl ImageFormat {
    /// Short uppercase label used in the response panel (`PNG`, `JPEG`, …).
    pub const fn label(self) -> &'static str {
        match self {
            ImageFormat::Png => "PNG",
            ImageFormat::Jpeg => "JPEG",
            ImageFormat::Webp => "WEBP",
            ImageFormat::Svg => "SVG",
        }
    }
}

/// Format of a response body, used to pick a renderer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ResponseFormat {
    Json,
    Xml,
    Html,
    Yaml,
    Csv,
    Sse,
    Image(ImageFormat),
    #[default]
    Plain,
}

impl ResponseFormat {
    /// Short uppercase label shown next to the response body.
    pub const fn label(self) -> &'static str {
        match self {
            ResponseFormat::Json => "JSON",
            ResponseFormat::Xml => "XML",
            ResponseFormat::Html => "HTML",
            ResponseFormat::Yaml => "YAML",
            ResponseFormat::Csv => "CSV",
            ResponseFormat::Sse => "SSE",
            ResponseFormat::Image(image) => image.label(),
            ResponseFormat::Plain => "TEXT",
        }
    }

    pub const fn is_image(self) -> bool {
        matches!(self, ResponseFormat::Image(_))
    }
}

/// The media type of a `Content-Type` value: everything before the first `;`,
/// trimmed. Returns an empty string for values without any media type.
pub fn media_type(content_type: &str) -> &str {
    content_type.split(';').next().unwrap_or("").trim()
}

/// Map a single `Content-Type` header value to a format.
///
/// Returns `None` for missing, templated (`{{…}}`), or unrecognized media types so
/// callers can fall back to sniffing.
pub fn content_type_format(content_type: &str) -> Option<ResponseFormat> {
    let media = media_type(content_type);
    if media.is_empty() || media.contains("{{") {
        return None;
    }
    let lower = media.to_ascii_lowercase();
    let (type_, subtype) = lower.split_once('/')?;
    if type_.is_empty() || subtype.is_empty() {
        return None;
    }
    let format = match (type_, subtype) {
        ("application", "json") => ResponseFormat::Json,
        ("text", "xml") | ("application", "xml") => ResponseFormat::Xml,
        ("text", "html") | ("application", "xhtml+xml") => ResponseFormat::Html,
        ("text", "yaml") | ("application", "yaml") | ("application", "x-yaml") => {
            ResponseFormat::Yaml
        }
        ("text", "csv") | ("text", "tab-separated-values") => ResponseFormat::Csv,
        ("text", "event-stream") => ResponseFormat::Sse,
        ("image", "png") => ResponseFormat::Image(ImageFormat::Png),
        ("image", "jpeg") | ("image", "jpg") => ResponseFormat::Image(ImageFormat::Jpeg),
        ("image", "webp") => ResponseFormat::Image(ImageFormat::Webp),
        ("image", "svg+xml") => ResponseFormat::Image(ImageFormat::Svg),
        _ if subtype.ends_with("+json") => ResponseFormat::Json,
        _ if subtype.ends_with("+xml") => ResponseFormat::Xml,
        _ if subtype.ends_with("+yaml") => ResponseFormat::Yaml,
        _ => return None,
    };
    Some(format)
}

/// Last `Content-Type` header wins, matching the request-side highlighting rule.
pub fn header_content_type(headers: &[(String, String)]) -> Option<&str> {
    headers
        .iter()
        .rev()
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.as_str())
}

/// Format declared by the response headers, if any.
pub fn header_format(headers: &[(String, String)]) -> Option<ResponseFormat> {
    header_content_type(headers).and_then(content_type_format)
}

/// Whether a `Content-Type` header value explicitly declares JSON (`Some(true)`),
/// explicitly declares a non-JSON media type (`Some(false)`), or is empty/templated (`None`).
pub(crate) fn is_json_content_type(value: &str) -> Option<bool> {
    let media = media_type(value);
    if media.is_empty() || media.contains("{{") {
        None
    } else {
        Some(content_type_format(value) == Some(ResponseFormat::Json))
    }
}

/// Inspect parsed request headers to determine whether the body should be treated as JSON.
/// Follows the last-header-wins rule of [`header_content_type`].
pub fn headers_json_content_type(headers: &[(String, String)]) -> Option<bool> {
    header_content_type(headers).and_then(is_json_content_type)
}

/// Identify an image from its magic bytes. SVG has no magic bytes, so it is only
/// recognized through `Content-Type`.
pub fn sniff_image(body: &[u8]) -> Option<ImageFormat> {
    if body.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImageFormat::Png)
    } else if body.starts_with(b"\xff\xd8\xff") {
        Some(ImageFormat::Jpeg)
    } else if body.len() >= 12 && body.starts_with(b"RIFF") && &body[8..12] == b"WEBP" {
        Some(ImageFormat::Webp)
    } else {
        None
    }
}

const SNIFF_BYTES: usize = 4096;

/// Guess a format from the body alone. Only unambiguous shapes are recognized:
/// image magic bytes, JSON containers, and markup. Everything else stays plain.
pub fn sniff_format(body: &[u8]) -> ResponseFormat {
    if let Some(image) = sniff_image(body) {
        return ResponseFormat::Image(image);
    }
    let head = &body[..body.len().min(SNIFF_BYTES)];
    let text = String::from_utf8_lossy(head);
    let trimmed = crate::strip_utf8_bom(&text).trim_start();
    if trimmed.starts_with('<') {
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("<!doctype html") || lower.contains("<html") {
            ResponseFormat::Html
        } else {
            ResponseFormat::Xml
        }
    } else if trimmed.starts_with('{') || trimmed.starts_with('[') {
        ResponseFormat::Json
    } else {
        ResponseFormat::Plain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detect_format(headers: &[(String, String)], body: &[u8]) -> ResponseFormat {
        header_format(headers).unwrap_or_else(|| sniff_format(body))
    }

    fn headers(content_type: &str) -> Vec<(String, String)> {
        vec![("Content-Type".into(), content_type.into())]
    }

    #[test]
    fn maps_media_types_including_structured_suffixes_and_parameters() {
        for (value, expected) in [
            ("application/json", ResponseFormat::Json),
            ("APPLICATION/JSON; charset=utf-8", ResponseFormat::Json),
            ("application/problem+json", ResponseFormat::Json),
            ("text/xml", ResponseFormat::Xml),
            ("application/soap+xml; charset=utf-8", ResponseFormat::Xml),
            ("text/html; charset=UTF-8", ResponseFormat::Html),
            ("application/xhtml+xml", ResponseFormat::Html),
            ("application/yaml", ResponseFormat::Yaml),
            ("text/yaml", ResponseFormat::Yaml),
            ("application/vnd.api+yaml", ResponseFormat::Yaml),
            ("text/csv", ResponseFormat::Csv),
            ("text/tab-separated-values", ResponseFormat::Csv),
            ("text/event-stream", ResponseFormat::Sse),
            ("image/png", ResponseFormat::Image(ImageFormat::Png)),
            ("image/jpeg", ResponseFormat::Image(ImageFormat::Jpeg)),
            ("image/jpg", ResponseFormat::Image(ImageFormat::Jpeg)),
            ("image/webp", ResponseFormat::Image(ImageFormat::Webp)),
            ("image/svg+xml", ResponseFormat::Image(ImageFormat::Svg)),
        ] {
            assert_eq!(content_type_format(value), Some(expected), "{value}");
        }
        assert_eq!(ResponseFormat::Image(ImageFormat::Svg).label(), "SVG");
        assert!(ResponseFormat::Image(ImageFormat::Png).is_image());
        assert!(!ResponseFormat::Xml.is_image());
    }

    #[test]
    fn unknown_missing_and_templated_content_types_fall_back_to_sniffing() {
        for value in ["text/plain", "application/octet-stream", "", "  ", "+json"] {
            assert_eq!(content_type_format(value), None, "{value:?}");
        }
        assert_eq!(content_type_format("application/{{subtype}}"), None);
        assert_eq!(header_format(&[]), None);
        assert_eq!(header_format(&headers("text/plain")), None);
        assert_eq!(
            detect_format(&headers("text/plain"), b"{\"a\":1}"),
            ResponseFormat::Json
        );
        assert_eq!(
            detect_format(&headers("text/plain"), b"plain words"),
            ResponseFormat::Plain
        );
    }

    #[test]
    fn last_content_type_header_wins() {
        let both = vec![
            ("Content-Type".into(), "application/json".into()),
            ("content-type".into(), "text/csv".into()),
        ];
        assert_eq!(header_content_type(&both), Some("text/csv"));
        assert_eq!(header_format(&both), Some(ResponseFormat::Csv));
    }

    #[test]
    fn sniffs_images_markup_and_json_containers() {
        assert_eq!(
            sniff_format(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"),
            ResponseFormat::Image(ImageFormat::Png)
        );
        assert_eq!(
            sniff_format(b"\xff\xd8\xff\xe0\x00\x10JFIF"),
            ResponseFormat::Image(ImageFormat::Jpeg)
        );
        assert_eq!(
            sniff_format(b"RIFF\x24\x00\x00\x00WEBPVP8 "),
            ResponseFormat::Image(ImageFormat::Webp)
        );
        assert_eq!(sniff_image(b"not an image"), None);

        assert_eq!(
            sniff_format(b"<?xml version=\"1.0\"?><a/>"),
            ResponseFormat::Xml
        );
        assert_eq!(
            sniff_format(b"  <root><child/></root>"),
            ResponseFormat::Xml
        );
        assert_eq!(
            sniff_format(b"<!DOCTYPE html>\n<html><body>hi</body></html>"),
            ResponseFormat::Html
        );
        assert_eq!(
            sniff_format(b"\xef\xbb\xbf<HTML lang=\"en\">"),
            ResponseFormat::Html
        );
        assert_eq!(sniff_format(b"\n  [1, 2, 3]"), ResponseFormat::Json);
        assert_eq!(sniff_format(b"id,name\n1,Ada\n"), ResponseFormat::Plain);
        // Binary bodies without a recognizable prefix stay plain.
        assert_eq!(sniff_format(&[0, 255, 1]), ResponseFormat::Plain);
    }

    #[test]
    fn declared_format_wins_over_body_shape() {
        assert_eq!(
            detect_format(&headers("text/csv"), b"<root/>"),
            ResponseFormat::Csv
        );
        // Unrecognized media types still fall back to sniffing.
        assert_eq!(
            detect_format(&headers("text/plain"), b"<root/>"),
            ResponseFormat::Xml
        );
        assert_eq!(
            detect_format(&headers("application/json"), b"not json"),
            ResponseFormat::Json
        );
        assert_eq!(
            detect_format(&headers("image/svg+xml"), b"<svg xmlns=\"x\"/>"),
            ResponseFormat::Image(ImageFormat::Svg)
        );
    }

    #[test]
    fn media_type_strips_parameters() {
        assert_eq!(media_type("text/csv; charset=utf-8"), "text/csv");
        assert_eq!(media_type(" application/json "), "application/json");
        assert_eq!(media_type(""), "");
    }
}
