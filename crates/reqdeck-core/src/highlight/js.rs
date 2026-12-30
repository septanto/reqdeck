use super::{Span, TokenKind, push_span, split_leading_bom};

/// Result of lexing JavaScript with literal-closure and template-slash diagnostics for
/// [`crate::script::hooks`].
#[derive(Debug)]
pub(crate) struct JsLexResult {
    pub spans: Vec<Span>,
    /// First byte offset of an unclosed string, template, or block comment.
    pub unterminated: Option<usize>,
    /// First byte offset of a `/` inside a template `${...}` expression whose regex vs division
    /// reading is ambiguous and could change template/brace boundaries.
    pub ambiguous_template_slash: Option<usize>,
}

/// Lightweight UTF-8-safe JavaScript lexer for Raw-view highlighting of `.http.js` sidecars.
pub fn js_spans(text: &str) -> Vec<Span> {
    lex_js(text, true).spans
}

/// Strict JavaScript lexing that keeps adjacent string/template/regex literals separate and
/// reports unclosed literals or ambiguous `/` inside template `${...}` expressions.
pub(crate) fn js_lex_strict(text: &str) -> JsLexResult {
    lex_js(text, false)
}

fn push_string_span(spans: &mut Vec<Span>, start: usize, end: usize, merge_strings: bool) {
    if merge_strings {
        push_span(spans, start, end, TokenKind::String);
    } else if start < end {
        spans.push(Span {
            range: start..end,
            kind: TokenKind::String,
        });
    }
}

fn lex_js(text: &str, merge_strings: bool) -> JsLexResult {
    let mut spans = Vec::new();
    let (offset, content) = split_leading_bom(&mut spans, text);
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut expect_expr = true;
    let mut regex_cache = RegexScanCache::default();
    let mut unterminated: Option<usize> = None;
    let mut ambiguous_template_slash: Option<usize> = None;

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
            let (end, closed) = scan_js_block_comment(bytes, i);
            if !closed {
                unterminated.get_or_insert(offset + start);
            }
            i = end;
            push_span(&mut spans, offset + start, offset + i, TokenKind::Comment);
            continue;
        }
        // Regex literal `/pattern/flags` when in expression position
        if b == b'/'
            && expect_expr
            && let Some(regex_end) = scan_js_regex(content, i, &mut regex_cache)
        {
            push_string_span(&mut spans, offset + i, offset + regex_end, merge_strings);
            i = regex_end;
            expect_expr = false;
            continue;
        }
        // Strings (`"..."`, `'...'`, `` `...` ``)
        if matches!(b, b'"' | b'\'' | b'`') {
            let start = i;
            if b == b'`' {
                let scan = scan_js_template(content, i, &mut regex_cache);
                if !scan.closed {
                    unterminated.get_or_insert(offset + start);
                }
                if let Some(at) = scan.unterminated {
                    unterminated.get_or_insert(offset + at);
                }
                if let Some(at) = scan.ambiguous_slash {
                    ambiguous_template_slash.get_or_insert(offset + at);
                }
                i = scan.end;
            } else {
                let (end, closed) = scan_js_quoted(content, i);
                if !closed {
                    unterminated.get_or_insert(offset + start);
                }
                i = end;
            }
            push_string_span(&mut spans, offset + start, offset + i, merge_strings);
            expect_expr = false;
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
            expect_expr = false;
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
            } else if is_js_reqdeck_global(word) {
                TokenKind::Variable
            } else {
                TokenKind::Plain
            };
            push_span(&mut spans, offset + start, offset + i, kind);
            expect_expr = expression_follows_word(word);
            continue;
        }
        // Any other UTF-8 character
        let ch = content[i..].chars().next().expect("valid UTF-8");
        let ch_len = ch.len_utf8();
        push_span(
            &mut spans,
            offset + i,
            offset + i + ch_len,
            TokenKind::Plain,
        );
        if !ch.is_whitespace() {
            expect_expr = expression_follows_byte(b);
        }
        i += ch_len;
    }
    JsLexResult {
        spans,
        unterminated,
        ambiguous_template_slash,
    }
}

/// Whether an expression (and so a regex literal) can start right after keyword `word`.
fn expression_follows_word(word: &str) -> bool {
    matches!(
        word,
        "return"
            | "throw"
            | "case"
            | "in"
            | "of"
            | "typeof"
            | "void"
            | "delete"
            | "new"
            | "await"
            | "yield"
            | "else"
            | "do"
    )
}

/// Whether an expression (and so a regex literal) can start right after punctuation `b`.
fn expression_follows_byte(b: u8) -> bool {
    matches!(
        b,
        b'(' | b'['
            | b'{'
            | b','
            | b';'
            | b':'
            | b'='
            | b'!'
            | b'?'
            | b'&'
            | b'|'
            | b'^'
            | b'~'
            | b'+'
            | b'-'
            | b'*'
            | b'/'
            | b'%'
            | b'<'
            | b'>'
    )
}

/// Return the offset after the escape sequence whose backslash is at `start`, stepping over
/// the full UTF-8 character that follows it.
fn skip_js_escape(content: &str, start: usize) -> usize {
    let next = start + 1;
    next + content[next..].chars().next().map_or(0, char::len_utf8)
}

/// Return `(end, closed)` for the `/* ... */` comment starting at `start`.
fn scan_js_block_comment(bytes: &[u8], start: usize) -> (usize, bool) {
    match bytes[start + 2..].windows(2).position(|pair| pair == b"*/") {
        Some(pos) => (start + 2 + pos + 2, true),
        None => (bytes.len(), false),
    }
}

/// Return `(end, closed)` for the `"..."` or `'...'` literal starting at `start`. An unclosed
/// literal ends after the line break.
fn scan_js_quoted(content: &str, start: usize) -> (usize, bool) {
    let bytes = content.as_bytes();
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'\\' {
            i = skip_js_escape(content, i);
            continue;
        }
        i += 1;
        if c == quote {
            return (i, true);
        }
        if c == b'\n' {
            return (i, false);
        }
    }
    (i, false)
}

struct TemplateScan {
    end: usize,
    closed: bool,
    unterminated: Option<usize>,
    ambiguous_slash: Option<usize>,
}

/// Whether a regex candidate inside a template `${...}` expression cannot change template or
/// brace nesting if read as code instead (no quotes, backticks, escapes, comments, or
/// unbalanced brackets).
fn is_neutral_template_slash(text: &str) -> bool {
    let mut open = Vec::new();
    for b in text.bytes() {
        match b {
            b'"' | b'\'' | b'`' | b'\\' => return false,
            b'(' => open.push(b')'),
            b'[' => open.push(b']'),
            b'{' => open.push(b'}'),
            b')' | b']' | b'}' if open.pop() != Some(b) => return false,
            _ => {}
        }
    }
    open.is_empty() && !text[1..].contains("/*") && !text[1..].contains("//")
}

/// Scan the template literal starting at `start`, including any templates nested inside its
/// `${...}` expressions (end of input if unclosed).
fn scan_js_template(content: &str, start: usize, regex_cache: &mut RegexScanCache) -> TemplateScan {
    let bytes = content.as_bytes();
    let len = bytes.len();
    // Open `{` count of each `${...}` expression we are inside, innermost last.
    let mut expr_depths: Vec<usize> = Vec::new();
    let mut in_text = true;
    let mut expect_expr = true;
    let mut after_dot = false;
    let mut prev_sign: Option<u8> = None;
    let mut slash_could_be_div = false;
    let mut unterminated: Option<usize> = None;
    let mut ambiguous_slash: Option<usize> = None;
    let mut i = start + 1;
    while i < len {
        let c = bytes[i];
        if in_text {
            match c {
                b'\\' => i = skip_js_escape(content, i),
                b'`' => {
                    i += 1;
                    if expr_depths.is_empty() {
                        return TemplateScan {
                            end: i,
                            closed: true,
                            unterminated,
                            ambiguous_slash,
                        };
                    }
                    in_text = false;
                    expect_expr = false;
                    after_dot = false;
                    prev_sign = None;
                    slash_could_be_div = false;
                }
                b'$' if bytes.get(i + 1) == Some(&b'{') => {
                    i += 2;
                    expr_depths.push(0);
                    in_text = false;
                    expect_expr = true;
                    after_dot = false;
                    prev_sign = None;
                    slash_could_be_div = false;
                }
                _ => i += 1,
            }
            continue;
        }
        match c {
            b'`' => {
                in_text = true;
                i += 1;
            }
            b'"' | b'\'' => {
                let (end, closed) = scan_js_quoted(content, i);
                if !closed {
                    unterminated.get_or_insert(i);
                }
                i = end;
                expect_expr = false;
                after_dot = false;
                prev_sign = None;
                slash_could_be_div = false;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let (end, closed) = scan_js_block_comment(bytes, i);
                if !closed {
                    unterminated.get_or_insert(i);
                }
                i = end;
            }
            b'/' => {
                let regex_end = scan_js_regex(content, i, regex_cache);
                if expect_expr {
                    if let Some(end) = regex_end {
                        if slash_could_be_div && !is_neutral_template_slash(&content[i..end]) {
                            ambiguous_slash.get_or_insert(i);
                        }
                        i = end;
                        expect_expr = false;
                    } else {
                        i += 1;
                        expect_expr = true;
                    }
                } else {
                    if let Some(end) = regex_end
                        && !is_neutral_template_slash(&content[i..end])
                    {
                        ambiguous_slash.get_or_insert(i);
                    }
                    i += 1;
                    expect_expr = true;
                }
                after_dot = false;
                prev_sign = None;
                slash_could_be_div = false;
            }
            b'}' => {
                i += 1;
                match expr_depths.last_mut() {
                    Some(depth) if *depth > 0 => {
                        *depth -= 1;
                        expect_expr = false;
                        after_dot = false;
                        prev_sign = None;
                        slash_could_be_div = false;
                    }
                    _ => {
                        expr_depths.pop();
                        in_text = true;
                    }
                }
            }
            _ if is_js_ident_start(c) => {
                let word_start = i;
                while i < len && is_js_ident_continue(bytes[i]) {
                    i += 1;
                }
                let word = &content[word_start..i];
                expect_expr = expression_follows_word(word);
                slash_could_be_div = after_dot || matches!(word, "of" | "await" | "yield");
                after_dot = false;
                prev_sign = None;
            }
            _ => {
                if c == b'{'
                    && let Some(depth) = expr_depths.last_mut()
                {
                    *depth += 1;
                }
                let ch = content[i..].chars().next().expect("valid UTF-8");
                if !ch.is_whitespace() {
                    expect_expr = expression_follows_byte(c);
                    slash_could_be_div = matches!(c, b'+' | b'-') && prev_sign == Some(c);
                    prev_sign = matches!(c, b'+' | b'-').then_some(c);
                    after_dot = c == b'.';
                }
                i += ch.len_utf8();
            }
        }
    }
    TemplateScan {
        end: len,
        closed: false,
        unterminated,
        ambiguous_slash,
    }
}

/// Return the end of the regex literal that would start at the `/` at byte `start`, whether
/// or not the lexer read that slash as division.
pub(crate) fn possible_js_regex_end(content: &str, start: usize) -> Option<usize> {
    scan_js_regex(content, start, &mut RegexScanCache::default())
}

/// Tracks a proven `[from, eol)` range on the current line that contains no unescaped `]`,
/// preventing repeated O(N) scans to EOL when a line has many `/[` sequences.
#[derive(Default)]
struct RegexScanCache {
    no_rbracket_from: usize,
    no_rbracket_eol: usize,
}

/// Scan a JavaScript regex literal `/pattern/flags` starting at `start` (where `bytes[start] == b'/'`).
/// Returns `Some(end)` if a closing `/` is found on the same line, else `None`.
fn scan_js_regex(content: &str, start: usize, cache: &mut RegexScanCache) -> Option<usize> {
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut i = start + 1;
    let mut in_class = false;
    let mut class_open: Option<usize> = None;
    while i < len {
        let c = bytes[i];
        if c == b'\n' || c == b'\r' {
            if let Some(open) = class_open {
                cache.no_rbracket_from = open;
                cache.no_rbracket_eol = i;
            }
            return None;
        }
        if c == b'\\' && i + 1 < len {
            i += 1;
            let ch_len = content[i..].chars().next().map_or(1, char::len_utf8);
            i += ch_len;
            continue;
        }
        if c == b'[' {
            if !in_class {
                if i < cache.no_rbracket_eol && i >= cache.no_rbracket_from {
                    return None;
                }
                in_class = true;
                class_open = Some(i);
            }
            i += 1;
            continue;
        }
        if c == b']' {
            in_class = false;
            class_open = None;
            i += 1;
            continue;
        }
        if c == b'/' && !in_class {
            i += 1;
            while i < len && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            return Some(i);
        }
        let ch_len = content[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    if let Some(open) = class_open {
        cache.no_rbracket_from = open;
        cache.no_rbracket_eol = len;
    }
    None
}

pub(crate) fn is_js_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || matches!(b, b'_' | b'$')
}

pub(crate) fn is_js_ident_continue(b: u8) -> bool {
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

pub(crate) fn is_js_reqdeck_global(word: &str) -> bool {
    matches!(
        word,
        "reqdeck"
            | "beforeEach"
            | "afterEach"
            | "onError"
            | "request"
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_repeated_unclosed_regex_classes_in_linear_time() {
        // Without memoizing unclosed `[` to EOL, 100k `/[` repetitions triggers ~10^10 steps.
        let pathological = format!("{}\nconst re = /[a-z]+/gi;", "/[".repeat(100_000));
        let spans = js_spans(&pathological);

        // Full byte coverage preserved.
        let mut cursor = 0;
        for span in &spans {
            assert_eq!(span.range.start, cursor);
            cursor = span.range.end;
        }
        assert_eq!(cursor, pathological.len());

        // Subsequent lines still highlight regex literals normally.
        let re_start = pathological.rfind("/[a-z]+/gi").unwrap();
        let re_span = spans
            .iter()
            .find(|s| s.range.start <= re_start && re_start < s.range.end)
            .expect("regex span on second line");
        assert_eq!(re_span.kind, TokenKind::String);
        assert_eq!(&pathological[re_span.range.clone()], "/[a-z]+/gi");
    }

    #[test]
    fn template_literals_include_nested_templates_and_expression_braces() {
        for template in [
            "`plain`",
            r"`escaped \` and \${ text`",
            "`a ${b ? `c ${d}` : \"}\"} e`",
            "`${{ a: { b: 1 } }.a.b}`",
            "`${s.replace(/[`}]/g, '')}`",
            "`${a /* } ` */ + b}`",
            "`é ${`ü`}`",
            "`$ {not} $`",
        ] {
            let source = format!("x({template}, {{ y }});");
            let spans = js_spans(&source);
            let span = spans
                .iter()
                .find(|span| span.range.start == 2)
                .expect("template span");
            assert_eq!(span.kind, TokenKind::String);
            assert_eq!(&source[span.range.clone()], template);
        }
    }

    #[test]
    fn unclosed_strings_comments_and_templates_cover_the_rest_of_the_source() {
        for source in ["`a ${b", "`a ${`b`", "/* a", "/*/", "'a\\", "`\\", "`${"] {
            let spans = js_spans(source);
            assert_eq!(spans.last().unwrap().range.end, source.len(), "{source}");
        }
    }

    #[test]
    fn preserves_valid_regex_after_unclosed_class_on_same_line() {
        let line = "/[x + /ok/g";
        let spans = js_spans(line);
        let re_start = line.find("/ok/g").unwrap();
        let re_span = spans
            .iter()
            .find(|s| s.range.start <= re_start && re_start < s.range.end)
            .expect("regex span after unclosed class");
        assert_eq!(re_span.kind, TokenKind::String);
        assert_eq!(&line[re_span.range.clone()], "/ok/g");
    }
}
