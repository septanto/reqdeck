//! Shared token walk over `.http.js` sources, used by the static diagnostics and the card
//! hook locator so both read `request("<id>", { ... })` the same way.

use super::catalog::decode_simple_js_string;
use crate::highlight::{Span, TokenKind, is_js_ident_continue, is_js_ident_start};

/// Lightweight non-trivia token slice extracted from `js_spans`.
#[derive(Clone, Debug)]
pub(super) struct Tok<'a> {
    pub text: &'a str,
    pub start: usize,
    pub kind: TokenKind,
}

impl Tok<'_> {
    pub fn end(&self) -> usize {
        self.start + self.text.len()
    }

    /// Whether this is the identifier or punctuation `text` (never a string literal).
    pub fn is(&self, text: &str) -> bool {
        self.kind != TokenKind::String && self.text == text
    }

    pub fn is_ident(&self) -> bool {
        self.kind != TokenKind::String
            && self
                .text
                .as_bytes()
                .first()
                .is_some_and(|&b| is_js_ident_start(b))
    }
}

/// Whether the token at `index` exists and is the identifier or punctuation `text`.
pub(super) fn tok_is(tokens: &[Tok<'_>], index: usize, text: &str) -> bool {
    tokens.get(index).is_some_and(|tok| tok.is(text))
}

pub(super) fn tokenize_non_trivia<'a>(source: &'a str, spans: &[Span]) -> Vec<Tok<'a>> {
    let mut out = Vec::new();
    for span in spans {
        if span.kind == TokenKind::Comment {
            continue;
        }
        let Some(slice) = source.get(span.range.clone()) else {
            continue;
        };
        if span.kind == TokenKind::String {
            out.push(Tok {
                text: slice,
                start: span.range.start,
                kind: TokenKind::String,
            });
            continue;
        }

        // Split plain/punctuation spans into individual punctuation symbols and identifiers
        // so `request("id", {` yields clean tokens `request`, `(`, `"id"`, `,`, `{`.
        let bytes = slice.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_whitespace() {
                i += 1;
                continue;
            }
            if is_js_ident_start(bytes[i]) {
                let s = i;
                i += 1;
                while i < bytes.len() && is_js_ident_continue(bytes[i]) {
                    i += 1;
                }
                out.push(Tok {
                    text: &slice[s..i],
                    start: span.range.start + s,
                    kind: span.kind,
                });
            } else {
                let ch = slice[i..].chars().next().expect("valid UTF-8");
                let len = ch.len_utf8();
                if ch.is_whitespace() {
                    i += len;
                    continue;
                }
                out.push(Tok {
                    text: &slice[i..i + len],
                    start: span.range.start + i,
                    kind: TokenKind::Plain,
                });
                i += len;
            }
        }
    }
    out
}

/// One comma-separated entry of an object literal, as token indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ObjectEntry {
    pub start: usize,
    /// Index just past the entry: its `,`, the closing `}`, or the end of input.
    pub end: usize,
}

/// Key of an [`ObjectEntry`] written as a plain name or string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct EntryKey {
    pub name: String,
    /// Token index of the name itself.
    pub index: usize,
    /// Written as an `async` method (`async after() {}`).
    pub async_method: bool,
}

impl ObjectEntry {
    /// Return the key, or `None` for spreads, computed keys, and other unusual forms.
    pub fn key(&self, tokens: &[Tok<'_>]) -> Option<EntryKey> {
        let async_method = tok_is(tokens, self.start, "async")
            && self.start + 1 < self.end
            && !tok_is(tokens, self.start + 1, ":")
            && !tok_is(tokens, self.start + 1, "(");
        let index = self.start + usize::from(async_method);
        let tok = tokens[..self.end].get(index)?;
        let name = if tok.kind == TokenKind::String {
            decode_simple_js_string(tok.text)?
        } else if tok.is_ident() {
            tok.text.to_owned()
        } else {
            return None;
        };
        Some(EntryKey {
            name,
            index,
            async_method,
        })
    }
}

/// Split the object literal whose `{` is at token `open` into its entries. Tolerates
/// unfinished input, so diagnostics can run while the user is typing.
pub(super) fn object_entries(tokens: &[Tok<'_>], open: usize) -> Vec<ObjectEntry> {
    let mut entries = Vec::new();
    let mut start = open + 1;
    let mut depth = 1usize;
    let mut i = start;
    while i < tokens.len() {
        let tok = &tokens[i];
        if tok.kind != TokenKind::String {
            match tok.text {
                "{" | "(" | "[" => depth += 1,
                "}" | ")" | "]" => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                "," if depth == 1 => {
                    if start < i {
                        entries.push(ObjectEntry { start, end: i });
                    }
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    if start < i {
        entries.push(ObjectEntry { start, end: i });
    }
    entries
}
