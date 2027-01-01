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

/// Zero-allocation ASCII case-insensitive substring check matching
/// `haystack.to_ascii_lowercase().contains(&needle.to_ascii_lowercase())`.
pub fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    let needle_bytes = needle.as_bytes();
    if needle_bytes.is_empty() {
        return true;
    }
    let haystack_bytes = haystack.as_bytes();
    if needle_bytes.len() > haystack_bytes.len() {
        return false;
    }
    let first = needle_bytes[0].to_ascii_lowercase();
    let last_start = haystack_bytes.len() - needle_bytes.len();
    let mut i = 0;
    while i <= last_start {
        if haystack_bytes[i].to_ascii_lowercase() == first
            && haystack_bytes[i..i + needle_bytes.len()].eq_ignore_ascii_case(needle_bytes)
        {
            return true;
        }
        i += 1;
    }
    false
}

/// Bounded `std::io::Write` buffer that fails with an error once output exceeds `max_bytes`.
pub(crate) struct LimitedBuffer {
    buf: Vec<u8>,
    max_bytes: usize,
    limit_error: &'static str,
}

impl LimitedBuffer {
    pub(crate) fn new(max_bytes: usize, limit_error: &'static str) -> Self {
        Self {
            buf: Vec::new(),
            max_bytes,
            limit_error,
        }
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.buf
    }
}

impl std::io::Write for LimitedBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.buf.len().saturating_add(bytes.len()) > self.max_bytes {
            return Err(std::io::Error::other(self.limit_error));
        }
        self.buf.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub mod body;
pub mod code_editor;
pub mod csv_table;
pub mod curl;
pub mod editor;
pub mod env;
pub mod explorer;
pub mod file_ops;
pub mod finder;
pub mod fs_safe;
pub mod highlight;
pub mod http;
pub mod http_lang;
pub(crate) mod importer;
pub mod json_tree;
pub mod markup;
pub mod openapi;
pub mod parser;
pub mod postman;
pub mod request;
pub mod response;
pub mod response_format;
pub mod response_ref;
pub mod runner;
pub mod script;
pub mod sse;
pub mod state;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod workspace;
pub mod yaml;

#[cfg(kani)]
mod kani_proofs {
    use super::*;

    #[kani::proof]
    #[kani::unwind(6)]
    fn strip_utf8_bom_bytes_exact_behavior() {
        let bytes: [u8; 4] = kani::any();
        let len: usize = kani::any();
        kani::assume(len <= bytes.len());
        let slice = &bytes[..len];

        let stripped = strip_utf8_bom_bytes(slice);
        if len >= 3 && slice[0] == 0xEF && slice[1] == 0xBB && slice[2] == 0xBF {
            assert_eq!(stripped.len(), len - 3);
            assert_eq!(stripped, &slice[3..]);
        } else {
            assert_eq!(stripped, slice);
        }
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn split_utf8_bom_preserves_length_invariant() {
        let has_bom: bool = kani::any();
        let tail: u8 = kani::any();
        kani::assume(tail < 128);

        let mut buf = [0u8; 4];
        // SAFETY: `tail < 128` is ASCII, and `[0xEF, 0xBB, 0xBF]` is the UTF-8 BOM.
        let text = if has_bom {
            buf[0] = 0xEF;
            buf[1] = 0xBB;
            buf[2] = 0xBF;
            buf[3] = tail;
            unsafe { std::str::from_utf8_unchecked(&buf) }
        } else {
            buf[0] = tail;
            unsafe { std::str::from_utf8_unchecked(&buf[..1]) }
        };

        let (bom_len, rest) = split_utf8_bom(text);
        assert_eq!(bom_len + rest.len(), text.len());
        assert_eq!(strip_utf8_bom(text), rest);
        if has_bom {
            assert_eq!(bom_len, 3);
            assert_eq!(rest.as_bytes(), &[tail]);
        } else {
            assert_eq!(bom_len, 0);
            assert_eq!(rest.as_bytes(), &[tail]);
        }
    }
}
