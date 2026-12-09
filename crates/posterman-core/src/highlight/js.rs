use super::{Span, TokenKind, push_span, split_leading_bom};

/// Lightweight UTF-8-safe JavaScript lexer for Raw-view highlighting of `.http.js` sidecars.
pub fn js_spans(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let (offset, content) = split_leading_bom(&mut spans, text);
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let b = bytes[i];
        // Line comment `// ...`
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            let start = i;
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            push_span(&mut spans, offset + start, offset + i, TokenKind::Comment);
            continue;
        }
        // Block comment `/* ... */`
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < len {
                i += 2;
            } else {
                i = len;
            }
            push_span(&mut spans, offset + start, offset + i, TokenKind::Comment);
            continue;
        }
        // Strings (`"..."`, `'...'`, `` `...` ``)
        if matches!(b, b'"' | b'\'' | b'`') {
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                let c = bytes[i];
                if c == b'\\' && i + 1 < len {
                    i += 1;
                    // Step over full UTF-8 char after escape.
                    let ch_len = content[i..].chars().next().map_or(1, char::len_utf8);
                    i += ch_len;
                    continue;
                }
                i += 1;
                if c == quote || (quote != b'`' && c == b'\n') {
                    break;
                }
            }
            push_span(&mut spans, offset + start, offset + i, TokenKind::String);
            continue;
        }
        // Numbers
        if b.is_ascii_digit() && (i == 0 || !is_js_ident_continue(bytes[i - 1])) {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'.')) {
                i += 1;
            }
            push_span(&mut spans, offset + start, offset + i, TokenKind::Number);
            continue;
        }
        // Identifiers & keywords
        if b.is_ascii_alphabetic() || matches!(b, b'_' | b'$') {
            let start = i;
            i += 1;
            while i < len && is_js_ident_continue(bytes[i]) {
                i += 1;
            }
            let word = &content[start..i];
            let kind = if is_js_keyword(word) {
                TokenKind::Method
            } else if is_js_posterman_global(word) {
                TokenKind::Variable
            } else {
                TokenKind::Plain
            };
            push_span(&mut spans, offset + start, offset + i, kind);
            continue;
        }
        // Any other UTF-8 character
        let ch_len = content[i..].chars().next().map_or(1, char::len_utf8);
        push_span(
            &mut spans,
            offset + i,
            offset + i + ch_len,
            TokenKind::Plain,
        );
        i += ch_len;
    }
    spans
}

fn is_js_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$')
}

fn is_js_keyword(word: &str) -> bool {
    matches!(
        word,
        "const"
            | "let"
            | "var"
            | "function"
            | "return"
            | "if"
            | "else"
            | "for"
            | "while"
            | "do"
            | "switch"
            | "case"
            | "default"
            | "break"
            | "continue"
            | "try"
            | "catch"
            | "finally"
            | "throw"
            | "new"
            | "typeof"
            | "instanceof"
            | "in"
            | "of"
            | "true"
            | "false"
            | "null"
            | "undefined"
            | "async"
            | "await"
            | "class"
            | "extends"
            | "this"
            | "void"
            | "delete"
    )
}

fn is_js_posterman_global(word: &str) -> bool {
    matches!(
        word,
        "posterman"
            | "vars"
            | "expect"
            | "test"
            | "fail"
            | "log"
            | "console"
            | "crypto"
            | "base64"
            | "url"
            | "now"
    )
}
