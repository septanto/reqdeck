//! Shell lexer and POSIX quoting helpers for cURL import/export.

use super::MAX_CURL_INPUT_BYTES;
use anyhow::{Result, bail};
use std::str::Chars;

/// Result of tokenizing a pasted shell invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShellTokens {
    pub tokens: Vec<String>,
    /// Unquoted shell operator where parsing stopped (e.g. `|`, `&&`, `>`, `;`).
    pub truncated_at: Option<String>,
}

/// Tokenize a single- or multi-line `curl` command from POSIX (`sh`/`bash`/`zsh`),
/// Windows `cmd` (`^` line continuations), or PowerShell (`` ` `` line continuations) clipboard text.
pub(crate) fn tokenize_shell_command(input: &str) -> Result<ShellTokens> {
    if input.len() > MAX_CURL_INPUT_BYTES {
        bail!("cURL command exceeds the 8 MiB limit");
    }
    let stripped = crate::strip_utf8_bom(input);
    let body = skip_leading_comments_and_blanks(stripped);
    if body.trim().is_empty() {
        bail!("Paste a curl command");
    }

    let mut chars = body.chars().peekable();
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut truncated_at: Option<String> = None;

    while let Some(&ch) = chars.peek() {
        match ch {
            // Line continuations / whitespace outside quotes
            ' ' | '\t' | '\r' | '\n' => {
                chars.next();
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            // POSIX backslash escape or line continuation
            '\\' => {
                chars.next();
                match chars.peek().copied() {
                    Some('\n') => {
                        chars.next();
                    }
                    Some('\r') => {
                        chars.next();
                        if chars.peek() == Some(&'\n') {
                            chars.next();
                        }
                    }
                    Some(next) => {
                        chars.next();
                        current.push(next);
                        in_token = true;
                    }
                    None => bail!("Trailing backslash at end of curl command"),
                }
            }
            // Windows cmd `^` line continuation (when directly before CR/LF)
            '^' if is_line_continuation_ahead(&chars) => {
                chars.next();
                consume_newline(&mut chars);
            }
            // PowerShell backtick `` ` `` line continuation (when directly before CR/LF)
            '`' if is_line_continuation_ahead(&chars) => {
                chars.next();
                consume_newline(&mut chars);
            }
            // Single-quoted literal string
            '\'' => {
                chars.next();
                in_token = true;
                let mut closed = false;
                for c in chars.by_ref() {
                    if c == '\'' {
                        closed = true;
                        break;
                    }
                    current.push(c);
                }
                if !closed {
                    bail!("Unterminated single quote in curl command");
                }
            }
            // ANSI-C `$'...'` string with backslash escapes
            '$' if peek_second(&chars) == Some('\'') => {
                chars.next(); // '$'
                chars.next(); // '\''
                in_token = true;
                parse_ansi_c_single_quoted(&mut chars, &mut current)?;
            }
            // Double-quoted POSIX string
            '"' => {
                chars.next();
                in_token = true;
                parse_double_quoted(&mut chars, &mut current)?;
            }
            // Unquoted shell operators / pipelines / redirections
            '|' | '&' | ';' | '>' | '<' if !tokens.is_empty() || in_token => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
                let op = read_shell_operator(&mut chars);
                truncated_at = Some(op);
                break;
            }
            // `2>&1` / `1>` style fd redirections when starting a new token
            '0'..='9' if !in_token && !tokens.is_empty() && peek_second(&chars) == Some('>') => {
                let mut op = String::new();
                op.push(chars.next().unwrap());
                op.push_str(&read_shell_operator(&mut chars));
                truncated_at = Some(op);
                break;
            }
            // Regular unquoted character
            _ => {
                chars.next();
                current.push(ch);
                in_token = true;
            }
        }
    }

    if in_token {
        tokens.push(current);
    }

    // Strip optional leading `$` shell prompt token (e.g. `$ curl https://...`).
    if tokens.first().is_some_and(|t| t == "$") && tokens.len() > 1 {
        tokens.remove(0);
    }

    Ok(ShellTokens {
        tokens,
        truncated_at,
    })
}

fn skip_leading_comments_and_blanks(mut text: &str) -> &str {
    loop {
        let trimmed = text.trim_start_matches([' ', '\t', '\r', '\n']);
        if trimmed.starts_with('#') {
            if let Some(nl) = trimmed.find('\n') {
                text = &trimmed[nl + 1..];
                continue;
            }
            return "";
        }
        return trimmed;
    }
}

fn peek_second(chars: &std::iter::Peekable<Chars<'_>>) -> Option<char> {
    let mut clone = chars.clone();
    clone.next()?;
    clone.next()
}

fn is_line_continuation_ahead(chars: &std::iter::Peekable<Chars<'_>>) -> bool {
    matches!(peek_second(chars), Some('\n' | '\r'))
}

fn consume_newline(chars: &mut std::iter::Peekable<Chars<'_>>) {
    if chars.peek() == Some(&'\r') {
        chars.next();
    }
    if chars.peek() == Some(&'\n') {
        chars.next();
    }
}

fn read_shell_operator(chars: &mut std::iter::Peekable<Chars<'_>>) -> String {
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut op = String::new();
    op.push(first);
    match (first, chars.peek().copied()) {
        ('|', Some('|')) | ('&', Some('&')) | ('>', Some('>')) => {
            op.push(chars.next().unwrap());
        }
        ('>', Some('&')) => {
            op.push(chars.next().unwrap());
            if let Some(fd @ '0'..='9') = chars.peek().copied() {
                op.push(fd);
                chars.next();
            }
        }
        _ => {}
    }
    op
}

fn parse_double_quoted(chars: &mut std::iter::Peekable<Chars<'_>>, out: &mut String) -> Result<()> {
    while let Some(c) = chars.next() {
        match c {
            '"' => return Ok(()),
            '\\' => match chars.peek().copied() {
                Some(next @ ('"' | '\\' | '$' | '`')) => {
                    chars.next();
                    out.push(next);
                }
                Some('\n') => {
                    chars.next();
                }
                Some('\r') => {
                    chars.next();
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                }
                // Preserve backslash for `\n`, `\t`, etc. so JSON escapes stay intact.
                Some(_) => out.push('\\'),
                None => bail!("Unterminated double quote in curl command"),
            },
            _ => out.push(c),
        }
    }
    bail!("Unterminated double quote in curl command")
}

fn parse_ansi_c_single_quoted(
    chars: &mut std::iter::Peekable<Chars<'_>>,
    out: &mut String,
) -> Result<()> {
    while let Some(c) = chars.next() {
        match c {
            '\'' => return Ok(()),
            '\\' => match chars.next() {
                Some('a') => out.push('\u{0007}'),
                Some('b') => out.push('\u{0008}'),
                Some('e' | 'E') => out.push('\u{001b}'),
                Some('f') => out.push('\u{000c}'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('v') => out.push('\u{000b}'),
                Some('\\') => out.push('\\'),
                Some('\'') => out.push('\''),
                Some('"') => out.push('"'),
                Some('?') => out.push('?'),
                Some('x') => {
                    if let Some(val) = read_hex_digits(chars, 2, false) {
                        if let Some(ch) = char::from_u32(val) {
                            out.push(ch);
                        } else {
                            out.push_str(&format!("\\x{val:02x}"));
                        }
                    } else {
                        out.push_str("\\x");
                    }
                }
                Some('u') => {
                    if let Some(val) = read_hex_digits(chars, 4, true)
                        && let Some(ch) = char::from_u32(val)
                    {
                        out.push(ch);
                    } else {
                        out.push_str("\\u");
                    }
                }
                Some('U') => {
                    if let Some(val) = read_hex_digits(chars, 8, true)
                        && let Some(ch) = char::from_u32(val)
                    {
                        out.push(ch);
                    } else {
                        out.push_str("\\U");
                    }
                }
                Some(d @ '0'..='7') => {
                    let mut val = (d as u32) - ('0' as u32);
                    for _ in 0..2 {
                        if let Some(next @ '0'..='7') = chars.peek().copied() {
                            val = val * 8 + (next as u32 - '0' as u32);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    if let Some(ch) = char::from_u32(val & 0xFF) {
                        out.push(ch);
                    }
                }
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => bail!("Unterminated $'...' quote in curl command"),
            },
            _ => out.push(c),
        }
    }
    bail!("Unterminated $'...' quote in curl command")
}

fn read_hex_digits(
    chars: &mut std::iter::Peekable<Chars<'_>>,
    max_digits: usize,
    exact: bool,
) -> Option<u32> {
    let mut clone = chars.clone();
    let mut val = 0u32;
    let mut count = 0usize;
    for _ in 0..max_digits {
        let Some(ch) = clone.peek().copied() else {
            break;
        };
        let Some(digit) = ch.to_digit(16) else {
            break;
        };
        val = val * 16 + digit;
        clone.next();
        count += 1;
    }
    if count == 0 || (exact && count != max_digits) {
        return None;
    }
    *chars = clone;
    Some(val)
}

/// Quote `value` safely for POSIX shells (`sh`/`bash`/`zsh`).
///
/// Uses single quotes `'...'` (with `'` escaped as `'\''`) for readability and
/// preserves literal newlines/tabs. Falls back to ANSI-C `$'...'` only when
/// `value` contains other control characters (such as `\r` or `\0`).
pub(crate) fn posix_quote(value: &str) -> String {
    let needs_ansi_c = value
        .chars()
        .any(|ch| ch.is_ascii_control() && !matches!(ch, '\n' | '\t'));
    if needs_ansi_c {
        let mut out = String::with_capacity(value.len() + 4);
        out.push_str("$'");
        for ch in value.chars() {
            match ch {
                '\\' => out.push_str("\\\\"),
                '\'' => out.push_str("\\'"),
                '\r' => out.push_str("\\r"),
                '\n' => out.push_str("\\n"),
                '\t' => out.push_str("\\t"),
                c if c.is_ascii_control() => {
                    out.push_str(&format!("\\x{:02x}", c as u32));
                }
                c => out.push(c),
            }
        }
        out.push('\'');
        out
    } else {
        let mut out = String::with_capacity(value.len() + 2);
        out.push('\'');
        for ch in value.chars() {
            if ch == '\'' {
                out.push_str("'\\''");
            } else {
                out.push(ch);
            }
        }
        out.push('\'');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_quotes_escapes_continuations_prompts_and_empty_tokens() {
        let input = "\u{feff}# copied from devtools\n\n$ curl \\\n  -H 'Accept: application/json' \\\n  --data-raw \"{\\\"a\\\":\\\"line\\n1\\\"}\" \\\n  -H '' \"\" \\\n  $'line1\\nline2\\t\\x41\\u0042' \\\n  https://example.test/api | jq .";
        let res = tokenize_shell_command(input).unwrap();
        assert_eq!(res.truncated_at.as_deref(), Some("|"));
        assert_eq!(
            res.tokens,
            vec![
                "curl",
                "-H",
                "Accept: application/json",
                "--data-raw",
                r#"{"a":"line\n1"}"#,
                "-H",
                "",
                "",
                "line1\nline2\tAB",
                "https://example.test/api",
            ]
        );
    }

    #[test]
    fn supports_cmd_caret_and_powershell_backtick_continuations() {
        let cmd = "curl ^\r\n  -X POST ^\r\n  https://example.test";
        assert_eq!(
            tokenize_shell_command(cmd).unwrap().tokens,
            vec!["curl", "-X", "POST", "https://example.test"]
        );

        let ps = "curl.exe `\n  -H \"X-A: 1\" `\n  https://example.test";
        assert_eq!(
            tokenize_shell_command(ps).unwrap().tokens,
            vec!["curl.exe", "-H", "X-A: 1", "https://example.test"]
        );
    }

    #[test]
    fn rejects_unterminated_quotes_trailing_backslash_and_oversized_input() {
        assert!(tokenize_shell_command("curl 'https://a.test").is_err());
        assert!(tokenize_shell_command("curl \"https://a.test").is_err());
        assert!(tokenize_shell_command("curl $'abc").is_err());
        assert!(tokenize_shell_command("curl https://a.test \\").is_err());
        assert!(tokenize_shell_command("").is_err());
        let big = "a".repeat(MAX_CURL_INPUT_BYTES + 1);
        assert!(tokenize_shell_command(&big).is_err());
    }

    #[test]
    fn posix_quote_handles_single_quotes_newlines_and_control_chars() {
        assert_eq!(posix_quote("hello"), "'hello'");
        assert_eq!(posix_quote("it's ok"), "'it'\\''s ok'");
        assert_eq!(posix_quote("a\nb\tc"), "'a\nb\tc'");
        assert_eq!(posix_quote("a\r\nb"), "$'a\\r\\nb'");
        assert_eq!(posix_quote("a\0b"), "$'a\\x00b'");
    }

    #[test]
    fn joins_adjacent_quoted_segments_and_stops_at_redirections() {
        let res = tokenize_shell_command("curl https://a.test/'foo'\"bar\" && echo done").unwrap();
        assert_eq!(res.tokens, vec!["curl", "https://a.test/foobar"]);
        assert_eq!(res.truncated_at.as_deref(), Some("&&"));

        let res2 = tokenize_shell_command("curl https://a.test 2>&1").unwrap();
        assert_eq!(res2.tokens, vec!["curl", "https://a.test"]);
        assert_eq!(res2.truncated_at.as_deref(), Some("2>&1"));
    }
}
