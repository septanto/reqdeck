/// UTF-8 byte-order mark character (`U+FEFF`).
pub const UTF8_BOM: char = '\u{feff}';

/// UTF-8 byte-order mark encoded as bytes (`EF BB BF`).
pub const UTF8_BOM_BYTES: &[u8] = b"\xEF\xBB\xBF";

/// Strip a single leading UTF-8 BOM (`U+FEFF`) from `text`, if present.
pub fn strip_utf8_bom(text: &str) -> &str {
    text.strip_prefix(UTF8_BOM).unwrap_or(text)
}

/// Strip a single leading UTF-8 BOM (`U+FEFF`) from `text`, returning `(bom_byte_len, rest)`.
pub fn split_utf8_bom(text: &str) -> (usize, &str) {
    match text.strip_prefix(UTF8_BOM) {
        Some(rest) => (UTF8_BOM.len_utf8(), rest),
        None => (0, text),
    }
}

/// Strip a single leading UTF-8 BOM (`EF BB BF`) from `bytes`, if present.
pub fn strip_utf8_bom_bytes(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(UTF8_BOM_BYTES).unwrap_or(bytes)
}

pub mod body;
pub mod code_editor;
pub mod csv_table;
pub mod editor;
pub mod env;
pub mod explorer;
pub mod file_ops;
pub mod finder;
pub mod fs_safe;
pub mod highlight;
pub mod http;
pub mod http_lang;
pub mod json_tree;
pub mod markup;
pub mod openapi;
pub mod parser;
pub mod request;
pub mod response;
pub mod response_format;
pub mod response_ref;
pub mod script;
pub mod sse;
pub mod state;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod workspace;
pub mod yaml;
