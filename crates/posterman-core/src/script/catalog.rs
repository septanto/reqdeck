//! Canonical metadata for Posterman's JavaScript scripting API, directives, and snippets.
//!
//! Kept in sync with `prelude.js` and `docs/scripting.md`. Powers hover tooltips,
//! the Snippets menu, Quick API Reference popover, and (Phase 3) autocomplete.

use crate::highlight::{TokenKind, js_spans};
use std::collections::BTreeSet;

/// Logical receiver / namespace for a Posterman scripting API entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ApiReceiver {
    Global,
    Req,
    Res,
    Ctx,
    Vars,
    Crypto,
    Base64,
    Url,
    Console,
    Posterman,
    Expect,
}

impl ApiReceiver {
    pub const ALL: [Self; 11] = [
        Self::Global,
        Self::Req,
        Self::Res,
        Self::Ctx,
        Self::Vars,
        Self::Expect,
        Self::Crypto,
        Self::Base64,
        Self::Url,
        Self::Console,
        Self::Posterman,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Global => "Hooks & Globals",
            Self::Req => "req (Request)",
            Self::Res => "res (Response)",
            Self::Ctx => "ctx (Context)",
            Self::Vars => "vars (Session)",
            Self::Expect => "expect(...) Matchers",
            Self::Crypto => "crypto",
            Self::Base64 => "base64",
            Self::Url => "url",
            Self::Console => "console",
            Self::Posterman => "posterman",
        }
    }

    pub fn from_ident(ident: &str) -> Option<Self> {
        match ident {
            "req" => Some(Self::Req),
            "res" => Some(Self::Res),
            "ctx" => Some(Self::Ctx),
            "vars" => Some(Self::Vars),
            "crypto" => Some(Self::Crypto),
            "base64" => Some(Self::Base64),
            "url" => Some(Self::Url),
            "console" => Some(Self::Console),
            "posterman" => Some(Self::Posterman),
            _ => None,
        }
    }
}

/// Documentation entry for a Posterman scripting global, property, method, or matcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApiDoc {
    pub receiver: ApiReceiver,
    pub name: &'static str,
    pub signature: &'static str,
    pub summary: &'static str,
    pub return_type: Option<&'static str>,
    pub note: Option<&'static str>,
    pub insert_template: &'static str,
}

/// Documentation entry for a leading `// @directive` comment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectiveDoc {
    pub name: &'static str,
    pub signature: &'static str,
    pub summary: &'static str,
    pub range: &'static str,
    pub insert_template: &'static str,
}

/// Category used to group recipes in the editor Snippets menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SnippetCategory {
    Hooks,
    Assertions,
    Variables,
    HeadersAndQuery,
    AuthAndCrypto,
    Directives,
}

impl SnippetCategory {
    pub const ALL: [Self; 6] = [
        Self::Hooks,
        Self::Assertions,
        Self::Variables,
        Self::HeadersAndQuery,
        Self::AuthAndCrypto,
        Self::Directives,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Hooks => "Hooks",
            Self::Assertions => "Assertions & Tests",
            Self::Variables => "Variables",
            Self::HeadersAndQuery => "Headers & Query",
            Self::AuthAndCrypto => "Auth & Crypto",
            Self::Directives => "Directives",
        }
    }
}

/// Reusable code snippet with a single cursor marker (`$0`) or single selected placeholder
/// (`${0:placeholder}`). Intentionally avoids multi-tabstop state for clean `TextEdit` undo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnippetTemplate {
    pub id: &'static str,
    pub label: &'static str,
    pub trigger: &'static str,
    pub category: SnippetCategory,
    pub description: &'static str,
    pub body: &'static str,
    pub top_level: bool,
}

/// Expanded snippet text with char-indexed cursor/selection offset relative to `text` start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpandedSnippet {
    pub text: String,
    pub cursor_char_offset: usize,
    pub select_char_len: usize,
}

pub fn all_api_docs() -> &'static [ApiDoc] {
    API_DOCS
}

pub fn all_directives() -> &'static [DirectiveDoc] {
    DIRECTIVE_DOCS
}

pub fn all_snippets() -> &'static [SnippetTemplate] {
    SNIPPETS
}

pub fn lookup_global(name: &str) -> Option<&'static ApiDoc> {
    API_DOCS
        .iter()
        .find(|doc| doc.receiver == ApiReceiver::Global && doc.name == name)
}

pub fn lookup_member(receiver: ApiReceiver, name: &str) -> Option<&'static ApiDoc> {
    API_DOCS
        .iter()
        .find(|doc| doc.receiver == receiver && doc.name == name)
}

pub fn lookup_directive(name: &str) -> Option<&'static DirectiveDoc> {
    DIRECTIVE_DOCS.iter().find(|doc| doc.name == name)
}

/// Expand a snippet template body with the given line indentation and line ending (`"\n"` or `"\r\n"`).
///
/// Supports:
/// - `$0`: places a collapsed caret at that position.
/// - `${0:default}`: inserts `default` and selects it (`select_char_len = default.chars().count()`).
///
/// If no marker is present, places the caret at the end of the expanded text.
pub fn expand_snippet(body: &str, indent: &str, line_ending: &str) -> ExpandedSnippet {
    let mut text = String::with_capacity(body.len() + indent.len() * 4);
    let mut cursor_char_offset: Option<usize> = None;
    let mut select_char_len = 0usize;
    let mut char_count = 0usize;

    let push_str = |text: &mut String, char_count: &mut usize, s: &str| {
        text.push_str(s);
        *char_count += s.chars().count();
    };

    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            push_str(&mut text, &mut char_count, line_ending);
            if !indent.is_empty() && i + 1 < bytes.len() && bytes[i + 1] != b'\n' {
                push_str(&mut text, &mut char_count, indent);
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'$' && cursor_char_offset.is_none() {
            if body[i..].starts_with("$0") {
                cursor_char_offset = Some(char_count);
                i += 2;
                continue;
            }
            if let Some(rest) = body[i..].strip_prefix("${0:")
                && let Some(close) = rest.find('}')
            {
                let placeholder = &rest[..close];
                cursor_char_offset = Some(char_count);
                select_char_len = placeholder.chars().count();
                push_str(&mut text, &mut char_count, placeholder);
                i += "${0:".len() + close + 1;
                continue;
            }
        }
        let ch = body[i..].chars().next().expect("valid UTF-8");
        text.push(ch);
        char_count += 1;
        i += ch.len_utf8();
    }

    ExpandedSnippet {
        text,
        cursor_char_offset: cursor_char_offset.unwrap_or(char_count),
        select_char_len,
    }
}

/// Build the unexpanded `request("<id>", { ... })` template string (with `${0:200}` marker)
/// for a `# @name` ID from the paired `.http` file.
pub fn request_hook_template(id: &str) -> String {
    let id_lit = serde_json::to_string(id).unwrap_or_else(|_| format!("\"{id}\""));
    let test_name = serde_json::to_string(&format!("{id} succeeds"))
        .unwrap_or_else(|_| format!("\"{id} succeeds\""));
    format!(
        "request({id_lit}, {{\n  after(res) {{\n    test({test_name}, () => {{\n      expect(res.status).toBe(${{0:200}});\n    }});\n  }},\n}});"
    )
}

/// Generate a `request("<id>", { ... })` hook stub for a `# @name` ID from the paired `.http` file.
pub fn request_hook_stub(id: &str, indent: &str, line_ending: &str) -> ExpandedSnippet {
    expand_snippet(&request_hook_template(id), indent, line_ending)
}

/// Extract `# @name` IDs already registered via `request("<id>", ...)` in `source`.
///
/// Uses the JS highlighter lexer so comments and unrelated strings are ignored.
pub fn registered_request_ids(source: &str) -> BTreeSet<String> {
    let spans = js_spans(source);
    let mut ids = BTreeSet::new();
    let mut i = 0;
    while i < spans.len() {
        let span = &spans[i];
        if span.kind == TokenKind::Variable
            && source.get(span.range.clone()) == Some("request")
            && !is_preceded_by_dot(source, &spans[..i])
            && let Some(paren_idx) = next_non_trivia(source, &spans, i + 1)
            && source
                .get(spans[paren_idx].range.clone())
                .is_some_and(|tok| tok.trim() == "(")
            && let Some(arg_idx) = next_non_trivia(source, &spans, paren_idx + 1)
            && spans[arg_idx].kind == TokenKind::String
            && let Some(lit) = source.get(spans[arg_idx].range.clone())
            && let Some(decoded) = decode_simple_js_string(lit)
        {
            ids.insert(decoded);
            i = arg_idx + 1;
            continue;
        }
        i += 1;
    }
    ids
}

/// Return `# @name` IDs from `paired_ids` (deduplicated, preserving file order) that do not
/// yet have a `request("<id>", ...)` registration in `source`.
pub fn unhooked_request_ids(source: &str, paired_ids: &[String]) -> Vec<String> {
    let registered = registered_request_ids(source);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for id in paired_ids {
        if !registered.contains(id) && seen.insert(id.as_str()) {
            out.push(id.clone());
        }
    }
    out
}

fn is_preceded_by_dot(source: &str, preceding: &[crate::highlight::Span]) -> bool {
    for span in preceding.iter().rev() {
        if span.kind == TokenKind::Comment {
            continue;
        }
        let Some(tok) = source.get(span.range.clone()) else {
            return false;
        };
        let trimmed = tok.trim_end();
        if trimmed.is_empty() {
            continue;
        }
        return trimmed.ends_with('.');
    }
    false
}

fn next_non_trivia(
    source: &str,
    spans: &[crate::highlight::Span],
    mut idx: usize,
) -> Option<usize> {
    while idx < spans.len() {
        let span = &spans[idx];
        if span.kind != TokenKind::Comment
            && source
                .get(span.range.clone())
                .is_some_and(|tok| !tok.chars().all(char::is_whitespace))
        {
            return Some(idx);
        }
        idx += 1;
    }
    None
}

pub(super) fn decode_simple_js_string(literal: &str) -> Option<String> {
    let bytes = literal.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let quote = bytes[0];
    if !matches!(quote, b'"' | b'\'' | b'`') || bytes[bytes.len() - 1] != quote {
        return None;
    }
    let inner = &literal[1..literal.len() - 1];
    if quote == b'`' && inner.contains("${") {
        return None;
    }
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let escaped = chars.next()?;
            match escaped {
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '\'' => out.push('\''),
                '`' => out.push('`'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            }
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

const DIRECTIVE_DOCS: &[DirectiveDoc] = &[
    DirectiveDoc {
        name: "@timeout",
        signature: "// @timeout <ms>",
        summary: "Caps per-hook execution time in milliseconds. Must appear in leading comments at the top of the file; can only lower the default.",
        range: "50–2000 ms (default: 2000 ms)",
        insert_template: "// @timeout ${0:1500}",
    },
    DirectiveDoc {
        name: "@memory",
        signature: "// @memory <MiB>",
        summary: "Caps QuickJS runtime memory in MiB. Must appear in leading comments at the top of the file; can only lower the default.",
        range: "8–64 MiB (default: 64 MiB)",
        insert_template: "// @memory ${0:32}",
    },
];

const API_DOCS: &[ApiDoc] = &[
    // ── Globals & Hooks ───────────────────────────────────────────────────────
    ApiDoc {
        receiver: ApiReceiver::Global,
        name: "beforeEach",
        signature: "beforeEach((req, ctx) => { ... })",
        summary: "Runs before every request in the paired .http file. `req` is mutable.",
        return_type: Some("void"),
        note: Some("Top-level only · max once per file · synchronous"),
        insert_template: "beforeEach((req, ctx) => {\n  $0\n});",
    },
    ApiDoc {
        receiver: ApiReceiver::Global,
        name: "afterEach",
        signature: "afterEach((res, req, ctx) => { ... })",
        summary: "Runs after every HTTP response in the paired .http file (`res` is guaranteed non-null; `req` is read-only).",
        return_type: Some("void"),
        note: Some("Top-level only · max once per file · synchronous"),
        insert_template: "afterEach((res, req, ctx) => {\n  $0\n});",
    },
    ApiDoc {
        receiver: ApiReceiver::Global,
        name: "onError",
        signature: "onError((err, req, ctx) => { ... })",
        summary: "Runs when a request fails at the transport/network layer before receiving an HTTP response.",
        return_type: Some("void"),
        note: Some("Top-level only · max once per file · `err` is a string"),
        insert_template: "onError((err, req, ctx) => {\n  console.error(`${req.method} ${req.url} failed: ${err}`);$0\n});",
    },
    ApiDoc {
        receiver: ApiReceiver::Global,
        name: "request",
        signature: "request(id, { before?, after?, onError? })",
        summary: "Registers per-request hooks matching `# @name <id>` in the paired .http file.",
        return_type: Some("void"),
        note: Some("Top-level only · unique `id` per file · unknown hook keys throw TypeError"),
        insert_template: "request(\"${0:request_id}\", {\n  after(res) {\n    expect(res.status).toBe(200);\n  },\n});",
    },
    ApiDoc {
        receiver: ApiReceiver::Global,
        name: "test",
        signature: "test(name, () => { ... })",
        summary: "Runs a named assertion block. Recorded on the Scripts tab without stopping subsequent tests.",
        return_type: Some("void"),
        note: None,
        insert_template: "test(\"${0:returns 200}\", () => {\n  expect(res.status).toBe(200);\n});",
    },
    ApiDoc {
        receiver: ApiReceiver::Global,
        name: "expect",
        signature: "expect(actual)",
        summary: "Creates an assertion wrapper supporting matchers (`toBe`, `toEqual`, `toContain`, `toHaveKey`, ...) and `.not`.",
        return_type: Some("Expectation"),
        note: Some("Throws AssertionError on failure"),
        insert_template: "expect(${0:res.status}).toBe(200);",
    },
    ApiDoc {
        receiver: ApiReceiver::Global,
        name: "fail",
        signature: "fail(message?)",
        summary: "Immediately throws an `AssertionError` with `message`.",
        return_type: Some("never"),
        note: None,
        insert_template: "fail(\"${0:Unexpected state}\");",
    },
    ApiDoc {
        receiver: ApiReceiver::Global,
        name: "log",
        signature: "log(...args)",
        summary: "Writes a log line to the Scripts tab (objects are JSON-formatted; secrets are masked).",
        return_type: Some("void"),
        note: None,
        insert_template: "log(${0:res.status});",
    },
    ApiDoc {
        receiver: ApiReceiver::Global,
        name: "now",
        signature: "now()",
        summary: "Returns the current UTC timestamp in milliseconds since the Unix epoch.",
        return_type: Some("number"),
        note: None,
        insert_template: "now()",
    },
    ApiDoc {
        receiver: ApiReceiver::Global,
        name: "vars",
        signature: "vars",
        summary: "Session variables and OS env access (`get`, `require`, `set`, `unset`, `env`). In-memory only; cleared on workspace/environment switch.",
        return_type: Some("VarsApi"),
        note: Some("Precedence: Session (vars.set) > File (@var) > Environment (env/*.env)"),
        insert_template: "vars.get(\"${0:token}\")",
    },
    ApiDoc {
        receiver: ApiReceiver::Global,
        name: "console",
        signature: "console",
        summary: "Level-tagged logger (`console.log`, `console.warn`, `console.error`) written to the Scripts tab.",
        return_type: Some("ConsoleApi"),
        note: None,
        insert_template: "console.log(${0:res.status});",
    },
    ApiDoc {
        receiver: ApiReceiver::Global,
        name: "crypto",
        signature: "crypto",
        summary: "Cryptographic helpers (`uuid`, `sha256`, `hmacSha256`).",
        return_type: Some("CryptoApi"),
        note: None,
        insert_template: "crypto.uuid()",
    },
    ApiDoc {
        receiver: ApiReceiver::Global,
        name: "base64",
        signature: "base64",
        summary: "Standard Base64 UTF-8 encoder and decoder (`encode`, `decode`).",
        return_type: Some("Base64Api"),
        note: None,
        insert_template: "base64.encode(${0:text})",
    },
    ApiDoc {
        receiver: ApiReceiver::Global,
        name: "url",
        signature: "url",
        summary: "RFC 3986 percent-encoding and decoding helpers (`encode`, `decode`).",
        return_type: Some("UrlApi"),
        note: None,
        insert_template: "url.encode(${0:text})",
    },
    ApiDoc {
        receiver: ApiReceiver::Global,
        name: "posterman",
        signature: "posterman",
        summary: "Posterman runtime metadata (`posterman.version`).",
        return_type: Some("{ version: string }"),
        note: None,
        insert_template: "posterman.version",
    },
    // ── req (Request) ─────────────────────────────────────────────────────────
    ApiDoc {
        receiver: ApiReceiver::Req,
        name: "method",
        signature: "req.method",
        summary: "HTTP method string (e.g. `\"GET\"`, `\"POST\"`).",
        return_type: Some("string"),
        note: Some("Mutable in before hooks · read-only in after/onError"),
        insert_template: "req.method",
    },
    ApiDoc {
        receiver: ApiReceiver::Req,
        name: "url",
        signature: "req.url",
        summary: "Full resolved request URL string.",
        return_type: Some("string"),
        note: Some("Mutable in before hooks · read-only in after/onError"),
        insert_template: "req.url",
    },
    ApiDoc {
        receiver: ApiReceiver::Req,
        name: "body",
        signature: "req.body",
        summary: "Request body text, or `null` for empty/binary/multipart bodies.",
        return_type: Some("string | null"),
        note: Some("Mutable in before hooks · read-only in after/onError"),
        insert_template: "req.body",
    },
    ApiDoc {
        receiver: ApiReceiver::Req,
        name: "headers",
        signature: "req.headers",
        summary: "Frozen object of lowercased header names to values (duplicates joined with `\", \"`).",
        return_type: Some("Readonly<Record<string, string>>"),
        note: Some("Use req.setHeader / addHeader / removeHeader to mutate"),
        insert_template: "req.headers",
    },
    ApiDoc {
        receiver: ApiReceiver::Req,
        name: "header",
        signature: "req.header(name)",
        summary: "First request header value matching `name` (case-insensitive), or `undefined`.",
        return_type: Some("string | undefined"),
        note: None,
        insert_template: "req.header(\"${0:Authorization}\")",
    },
    ApiDoc {
        receiver: ApiReceiver::Req,
        name: "allHeaders",
        signature: "req.allHeaders(name)",
        summary: "Array of all request header values matching `name` (case-insensitive).",
        return_type: Some("string[]"),
        note: None,
        insert_template: "req.allHeaders(\"${0:Accept}\")",
    },
    ApiDoc {
        receiver: ApiReceiver::Req,
        name: "setHeader",
        signature: "req.setHeader(name, value)",
        summary: "Replaces all headers matching `name` (case-insensitive), or adds it if absent.",
        return_type: Some("void"),
        note: Some("before hooks only"),
        insert_template: "req.setHeader(\"${0:Authorization}\", `Bearer ${vars.require(\"token\")}`);",
    },
    ApiDoc {
        receiver: ApiReceiver::Req,
        name: "addHeader",
        signature: "req.addHeader(name, value)",
        summary: "Appends a header without removing existing headers of the same name.",
        return_type: Some("void"),
        note: Some("before hooks only"),
        insert_template: "req.addHeader(\"${0:X-Custom}\", \"value\");",
    },
    ApiDoc {
        receiver: ApiReceiver::Req,
        name: "removeHeader",
        signature: "req.removeHeader(name)",
        summary: "Removes all headers matching `name` (case-insensitive).",
        return_type: Some("void"),
        note: Some("before hooks only"),
        insert_template: "req.removeHeader(\"${0:X-Debug}\");",
    },
    ApiDoc {
        receiver: ApiReceiver::Req,
        name: "query",
        signature: "req.query(name)",
        summary: "First query parameter value matching `name` on `req.url`, or `undefined`.",
        return_type: Some("string | undefined"),
        note: None,
        insert_template: "req.query(\"${0:limit}\")",
    },
    ApiDoc {
        receiver: ApiReceiver::Req,
        name: "setQuery",
        signature: "req.setQuery(name, value)",
        summary: "Replaces or appends query parameter `name` on `req.url` (accepts string, number, or boolean).",
        return_type: Some("void"),
        note: Some("before hooks only"),
        insert_template: "req.setQuery(\"${0:limit}\", 25);",
    },
    ApiDoc {
        receiver: ApiReceiver::Req,
        name: "removeQuery",
        signature: "req.removeQuery(name)",
        summary: "Removes all query parameters matching `name` from `req.url`.",
        return_type: Some("void"),
        note: Some("before hooks only"),
        insert_template: "req.removeQuery(\"${0:cursor}\");",
    },
    ApiDoc {
        receiver: ApiReceiver::Req,
        name: "json",
        signature: "req.json()",
        summary: "Lazily parses `req.body` as JSON on each call (returns a fresh object).",
        return_type: Some("any"),
        note: None,
        insert_template: "req.json()",
    },
    ApiDoc {
        receiver: ApiReceiver::Req,
        name: "setBody",
        signature: "req.setBody(text)",
        summary: "Sets `req.body` to a literal text string (or `null` to clear).",
        return_type: Some("void"),
        note: Some("before hooks only"),
        insert_template: "req.setBody(${0:\"\"});",
    },
    ApiDoc {
        receiver: ApiReceiver::Req,
        name: "setJson",
        signature: "req.setJson(value)",
        summary: "Serializes `value` as JSON, sets `req.body`, and sets `Content-Type: application/json` if absent.",
        return_type: Some("void"),
        note: Some("before hooks only"),
        insert_template: "req.setJson({ ${0:key}: \"value\" });",
    },
    ApiDoc {
        receiver: ApiReceiver::Req,
        name: "abort",
        signature: "req.abort(message?)",
        summary: "Immediately stops the send before any network call and records the reason on the Scripts tab.",
        return_type: Some("never"),
        note: Some("before hooks only"),
        insert_template: "req.abort(\"${0:Aborted by script}\");",
    },
    // ── res (Response, read-only) ─────────────────────────────────────────────
    ApiDoc {
        receiver: ApiReceiver::Res,
        name: "status",
        signature: "res.status",
        summary: "Numeric HTTP status code (e.g. `200`, `404`).",
        return_type: Some("number"),
        note: Some("Read-only"),
        insert_template: "res.status",
    },
    ApiDoc {
        receiver: ApiReceiver::Res,
        name: "reason",
        signature: "res.reason",
        summary: "HTTP status reason phrase (e.g. `\"OK\"`).",
        return_type: Some("string"),
        note: Some("Read-only"),
        insert_template: "res.reason",
    },
    ApiDoc {
        receiver: ApiReceiver::Res,
        name: "url",
        signature: "res.url",
        summary: "Final response URL string (after any redirects).",
        return_type: Some("string"),
        note: Some("Read-only"),
        insert_template: "res.url",
    },
    ApiDoc {
        receiver: ApiReceiver::Res,
        name: "elapsedMs",
        signature: "res.elapsedMs",
        summary: "Request round-trip duration in milliseconds.",
        return_type: Some("number"),
        note: Some("Read-only"),
        insert_template: "res.elapsedMs",
    },
    ApiDoc {
        receiver: ApiReceiver::Res,
        name: "headers",
        signature: "res.headers",
        summary: "Frozen object of lowercased response header names to values.",
        return_type: Some("Readonly<Record<string, string>>"),
        note: Some("Read-only"),
        insert_template: "res.headers",
    },
    ApiDoc {
        receiver: ApiReceiver::Res,
        name: "truncated",
        signature: "res.truncated",
        summary: "`true` if the response body exceeded the 8 MiB script-visible cap.",
        return_type: Some("boolean"),
        note: Some("Read-only"),
        insert_template: "res.truncated",
    },
    ApiDoc {
        receiver: ApiReceiver::Res,
        name: "header",
        signature: "res.header(name)",
        summary: "First response header value matching `name` (case-insensitive), or `undefined`.",
        return_type: Some("string | undefined"),
        note: None,
        insert_template: "res.header(\"${0:content-type}\")",
    },
    ApiDoc {
        receiver: ApiReceiver::Res,
        name: "allHeaders",
        signature: "res.allHeaders(name)",
        summary: "Array of all response header values matching `name` (case-insensitive; useful for `Set-Cookie`).",
        return_type: Some("string[]"),
        note: None,
        insert_template: "res.allHeaders(\"${0:set-cookie}\")",
    },
    ApiDoc {
        receiver: ApiReceiver::Res,
        name: "text",
        signature: "res.text()",
        summary: "Lazily decodes the response body as UTF-8 text (capped at 8 MiB).",
        return_type: Some("string"),
        note: None,
        insert_template: "res.text()",
    },
    ApiDoc {
        receiver: ApiReceiver::Res,
        name: "json",
        signature: "res.json()",
        summary: "Lazily parses `res.text()` as JSON and caches the result.",
        return_type: Some("any"),
        note: None,
        insert_template: "res.json()",
    },
    // ── ctx (Context) ─────────────────────────────────────────────────────────
    ApiDoc {
        receiver: ApiReceiver::Ctx,
        name: "run",
        signature: "ctx.run",
        summary: "Plain scratch object shared across all hooks of a single Send.",
        return_type: Some("Record<string, any>"),
        note: None,
        insert_template: "ctx.run.${0:key}",
    },
    ApiDoc {
        receiver: ApiReceiver::Ctx,
        name: "file",
        signature: "ctx.file",
        summary: "Workspace-relative POSIX path of the paired `.http` file (e.g. `\"api/users.http\"`).",
        return_type: Some("string"),
        note: Some("Read-only"),
        insert_template: "ctx.file",
    },
    ApiDoc {
        receiver: ApiReceiver::Ctx,
        name: "requestId",
        signature: "ctx.requestId",
        summary: "The `# @name` ID of the current request, or `null` if unnamed.",
        return_type: Some("string | null"),
        note: Some("Read-only"),
        insert_template: "ctx.requestId",
    },
    ApiDoc {
        receiver: ApiReceiver::Ctx,
        name: "requestName",
        signature: "ctx.requestName",
        summary: "The `###` heading title of the current request block.",
        return_type: Some("string"),
        note: Some("Read-only"),
        insert_template: "ctx.requestName",
    },
    ApiDoc {
        receiver: ApiReceiver::Ctx,
        name: "env",
        signature: "ctx.env",
        summary: "Selected environment name (e.g. `\"dev\"`), or `null` when None is selected.",
        return_type: Some("string | null"),
        note: Some("Read-only"),
        insert_template: "ctx.env",
    },
    // ── vars (Session variables) ──────────────────────────────────────────────
    ApiDoc {
        receiver: ApiReceiver::Vars,
        name: "get",
        signature: "vars.get(name)",
        summary: "Reads a resolved variable across session (`vars.set`), file `@var`, and selected `env/*.env`. Use `vars.env(name)` for OS process env.",
        return_type: Some("string | undefined"),
        note: None,
        insert_template: "vars.get(\"${0:token}\")",
    },
    ApiDoc {
        receiver: ApiReceiver::Vars,
        name: "require",
        signature: "vars.require(name)",
        summary: "Reads a resolved variable or throws an Error if it is not set.",
        return_type: Some("string"),
        note: None,
        insert_template: "vars.require(\"${0:token}\")",
    },
    ApiDoc {
        receiver: ApiReceiver::Vars,
        name: "set",
        signature: "vars.set(name, value)",
        summary: "Stores a literal string, number, or boolean in the in-memory session overlay (never re-expanded for `{{...}}`). Overrides file `@var` and `env/*.env`.",
        return_type: Some("void"),
        note: Some("Rolled back if the hook throws"),
        insert_template: "vars.set(\"${0:token}\", res.json().access_token);",
    },
    ApiDoc {
        receiver: ApiReceiver::Vars,
        name: "unset",
        signature: "vars.unset(name)",
        summary: "Removes `name` from the in-memory script session overlay.",
        return_type: Some("void"),
        note: Some("Rolled back if the hook throws"),
        insert_template: "vars.unset(\"${0:token}\");",
    },
    ApiDoc {
        receiver: ApiReceiver::Vars,
        name: "env",
        signature: "vars.env(name)",
        summary: "Explicitly reads an OS process environment variable (parallel to `{{$env.NAME}}`).",
        return_type: Some("string | undefined"),
        note: Some("Accessed values are masked in script logs"),
        insert_template: "vars.env(\"${0:API_KEY}\")",
    },
    // ── expect(...) matchers ──────────────────────────────────────────────────
    ApiDoc {
        receiver: ApiReceiver::Expect,
        name: "not",
        signature: "expect(actual).not",
        summary: "Negates the following matcher (e.g. `expect(x).not.toBe(\"\")`).",
        return_type: Some("Expectation"),
        note: None,
        insert_template: "not.",
    },
    ApiDoc {
        receiver: ApiReceiver::Expect,
        name: "toBe",
        signature: ".toBe(expected)",
        summary: "Passes when `Object.is(actual, expected)` is true.",
        return_type: Some("void"),
        note: None,
        insert_template: "toBe(${0:200})",
    },
    ApiDoc {
        receiver: ApiReceiver::Expect,
        name: "toEqual",
        signature: ".toEqual(expected)",
        summary: "Passes on deep structural equality for primitives, arrays, and plain objects.",
        return_type: Some("void"),
        note: None,
        insert_template: "toEqual(${0:{}})",
    },
    ApiDoc {
        receiver: ApiReceiver::Expect,
        name: "toContain",
        signature: ".toContain(item)",
        summary: "Passes when string contains substring or array contains deep-equal `item`.",
        return_type: Some("void"),
        note: None,
        insert_template: "toContain(${0:\"ok\"})",
    },
    ApiDoc {
        receiver: ApiReceiver::Expect,
        name: "toMatch",
        signature: ".toMatch(pattern)",
        summary: "Passes when string matches a `RegExp` or regex pattern string.",
        return_type: Some("void"),
        note: None,
        insert_template: "toMatch(${0:/pattern/})",
    },
    ApiDoc {
        receiver: ApiReceiver::Expect,
        name: "toBeTruthy",
        signature: ".toBeTruthy()",
        summary: "Passes when `Boolean(actual)` is `true`.",
        return_type: Some("void"),
        note: None,
        insert_template: "toBeTruthy()",
    },
    ApiDoc {
        receiver: ApiReceiver::Expect,
        name: "toHaveKey",
        signature: ".toHaveKey(key)",
        summary: "Passes when object has own property `key`.",
        return_type: Some("void"),
        note: None,
        insert_template: "toHaveKey(\"${0:id}\")",
    },
    ApiDoc {
        receiver: ApiReceiver::Expect,
        name: "toHaveLength",
        signature: ".toHaveLength(n)",
        summary: "Passes when string or array has `.length === n`.",
        return_type: Some("void"),
        note: None,
        insert_template: "toHaveLength(${0:1})",
    },
    ApiDoc {
        receiver: ApiReceiver::Expect,
        name: "toBeOneOf",
        signature: ".toBeOneOf(array)",
        summary: "Passes when `actual` matches an item in `array` (`Object.is`).",
        return_type: Some("void"),
        note: None,
        insert_template: "toBeOneOf([${0:200, 201}])",
    },
    ApiDoc {
        receiver: ApiReceiver::Expect,
        name: "toBeType",
        signature: ".toBeType(type)",
        summary: "Passes when type matches `\"string\"`, `\"number\"`, `\"boolean\"`, `\"object\"`, `\"array\"`, `\"null\"`, `\"undefined\"`, or `\"function\"`.",
        return_type: Some("void"),
        note: None,
        insert_template: "toBeType(\"${0:string}\")",
    },
    ApiDoc {
        receiver: ApiReceiver::Expect,
        name: "toBeGreaterThan",
        signature: ".toBeGreaterThan(n)",
        summary: "Passes when both values are numbers and `actual > n`.",
        return_type: Some("void"),
        note: None,
        insert_template: "toBeGreaterThan(${0:0})",
    },
    ApiDoc {
        receiver: ApiReceiver::Expect,
        name: "toBeLessThan",
        signature: ".toBeLessThan(n)",
        summary: "Passes when both values are numbers and `actual < n`.",
        return_type: Some("void"),
        note: None,
        insert_template: "toBeLessThan(${0:1000})",
    },
    // ── crypto / base64 / url / console / posterman ───────────────────────────
    ApiDoc {
        receiver: ApiReceiver::Crypto,
        name: "uuid",
        signature: "crypto.uuid()",
        summary: "Generates a random UUID v4 string.",
        return_type: Some("string"),
        note: None,
        insert_template: "crypto.uuid()",
    },
    ApiDoc {
        receiver: ApiReceiver::Crypto,
        name: "sha256",
        signature: "crypto.sha256(text)",
        summary: "Lowercase hex SHA-256 digest of UTF-8 `text`.",
        return_type: Some("string"),
        note: None,
        insert_template: "crypto.sha256(${0:text})",
    },
    ApiDoc {
        receiver: ApiReceiver::Crypto,
        name: "hmacSha256",
        signature: "crypto.hmacSha256(key, text)",
        summary: "Lowercase hex HMAC-SHA256 digest of UTF-8 `text` using `key`.",
        return_type: Some("string"),
        note: None,
        insert_template: "crypto.hmacSha256(${0:secret}, payload)",
    },
    ApiDoc {
        receiver: ApiReceiver::Base64,
        name: "encode",
        signature: "base64.encode(text)",
        summary: "Standard Base64 UTF-8 encode.",
        return_type: Some("string"),
        note: None,
        insert_template: "base64.encode(${0:text})",
    },
    ApiDoc {
        receiver: ApiReceiver::Base64,
        name: "decode",
        signature: "base64.decode(text)",
        summary: "Standard Base64 UTF-8 decode.",
        return_type: Some("string"),
        note: None,
        insert_template: "base64.decode(${0:encoded})",
    },
    ApiDoc {
        receiver: ApiReceiver::Url,
        name: "encode",
        signature: "url.encode(text)",
        summary: "RFC 3986 percent-encoding of `text`.",
        return_type: Some("string"),
        note: None,
        insert_template: "url.encode(${0:text})",
    },
    ApiDoc {
        receiver: ApiReceiver::Url,
        name: "decode",
        signature: "url.decode(text)",
        summary: "RFC 3986 percent-decoding of `text`.",
        return_type: Some("string"),
        note: None,
        insert_template: "url.decode(${0:encoded})",
    },
    ApiDoc {
        receiver: ApiReceiver::Console,
        name: "log",
        signature: "console.log(...args)",
        summary: "Writes an info log line to the Scripts tab.",
        return_type: Some("void"),
        note: None,
        insert_template: "console.log(${0:res.status});",
    },
    ApiDoc {
        receiver: ApiReceiver::Console,
        name: "warn",
        signature: "console.warn(...args)",
        summary: "Writes a warning log line to the Scripts tab.",
        return_type: Some("void"),
        note: None,
        insert_template: "console.warn(${0:\"warning\"});",
    },
    ApiDoc {
        receiver: ApiReceiver::Console,
        name: "error",
        signature: "console.error(...args)",
        summary: "Writes an error log line to the Scripts tab.",
        return_type: Some("void"),
        note: None,
        insert_template: "console.error(${0:err});",
    },
    ApiDoc {
        receiver: ApiReceiver::Posterman,
        name: "version",
        signature: "posterman.version",
        summary: "Current Posterman version string.",
        return_type: Some("string"),
        note: Some("Read-only"),
        insert_template: "posterman.version",
    },
];

const SNIPPETS: &[SnippetTemplate] = &[
    // ── Hooks ─────────────────────────────────────────────────────────────────
    SnippetTemplate {
        id: "hook_before_each",
        label: "beforeEach hook",
        trigger: "beforeEach",
        category: SnippetCategory::Hooks,
        description: "Run before every request in this .http file",
        body: "beforeEach((req, ctx) => {\n  $0\n});",
        top_level: true,
    },
    SnippetTemplate {
        id: "hook_after_each",
        label: "afterEach hook",
        trigger: "afterEach",
        category: SnippetCategory::Hooks,
        description: "Run after every HTTP response in this .http file",
        body: "afterEach((res, req, ctx) => {\n  log(`${req.method} ${req.url} -> ${res.status} (${res.elapsedMs} ms)`);$0\n});",
        top_level: true,
    },
    SnippetTemplate {
        id: "hook_on_error",
        label: "onError hook",
        trigger: "onError",
        category: SnippetCategory::Hooks,
        description: "Run when a request fails at the transport/network layer",
        body: "onError((err, req, ctx) => {\n  console.error(`${req.method} ${req.url} failed: ${err}`);$0\n});",
        top_level: true,
    },
    SnippetTemplate {
        id: "hook_request",
        label: "request(id, { before, after })",
        trigger: "request",
        category: SnippetCategory::Hooks,
        description: "Per-request hooks matching `# @name <id>`",
        body: "request(\"${0:request_id}\", {\n  before(req) {\n    \n  },\n  after(res) {\n    expect(res.status).toBe(200);\n  },\n});",
        top_level: true,
    },
    // ── Assertions & Tests ────────────────────────────────────────────────────
    SnippetTemplate {
        id: "assert_status_json",
        label: "Test status 200 & JSON key",
        trigger: "test",
        category: SnippetCategory::Assertions,
        description: "Named test asserting 200 status and a JSON property",
        body: "test(\"${0:returns valid response}\", () => {\n  expect(res.status).toBe(200);\n  expect(res.json()).toHaveKey(\"id\");\n});",
        top_level: false,
    },
    SnippetTemplate {
        id: "assert_status_one_of",
        label: "Assert status is 200 or 201",
        trigger: "expectStatus",
        category: SnippetCategory::Assertions,
        description: "Check HTTP status code is in a set of expected values",
        body: "expect(res.status).toBeOneOf([${0:200, 201}]);",
        top_level: false,
    },
    SnippetTemplate {
        id: "assert_response_time",
        label: "Assert response time < ms",
        trigger: "expectFast",
        category: SnippetCategory::Assertions,
        description: "Check response elapsed time is under a threshold",
        body: "expect(res.elapsedMs).toBeLessThan(${0:1000});",
        top_level: false,
    },
    // ── Variables ─────────────────────────────────────────────────────────────
    SnippetTemplate {
        id: "vars_extract_token",
        label: "Extract JSON field to vars.set",
        trigger: "varsSet",
        category: SnippetCategory::Variables,
        description: "Save a response JSON field to session variables",
        body: "vars.set(\"${0:token}\", res.json().access_token);",
        top_level: false,
    },
    SnippetTemplate {
        id: "vars_require",
        label: "Require variable (throws if missing)",
        trigger: "varsRequire",
        category: SnippetCategory::Variables,
        description: "Read a required variable from session, file @var, or env/*.env",
        body: "const ${0:token} = vars.require(\"token\");",
        top_level: false,
    },
    SnippetTemplate {
        id: "guard_prod_env",
        label: "Guard request against prod env",
        trigger: "guardProd",
        category: SnippetCategory::Variables,
        description: "Abort before sending when the active environment is prod",
        body: "if (ctx.env === \"${0:prod}\") {\n  req.abort(\"Refusing to run against prod\");\n}",
        top_level: false,
    },
    // ── Headers & Query ───────────────────────────────────────────────────────
    SnippetTemplate {
        id: "header_bearer",
        label: "Set Bearer Authorization header",
        trigger: "bearer",
        category: SnippetCategory::HeadersAndQuery,
        description: "Attach Authorization: Bearer header from session/env var",
        body: "req.setHeader(\"Authorization\", `Bearer ${vars.require(\"${0:token}\")}`);",
        top_level: false,
    },
    SnippetTemplate {
        id: "header_request_id",
        label: "Set X-Request-Id UUID header",
        trigger: "reqId",
        category: SnippetCategory::HeadersAndQuery,
        description: "Attach a fresh UUID v4 tracing header",
        body: "req.setHeader(\"${0:X-Request-Id}\", crypto.uuid());",
        top_level: false,
    },
    SnippetTemplate {
        id: "query_cursor",
        label: "Set or clear pagination cursor query",
        trigger: "queryCursor",
        category: SnippetCategory::HeadersAndQuery,
        description: "Attach cursor query param if saved in vars, else remove it",
        body: "const cursor = vars.get(\"${0:next_cursor}\");\nif (cursor) {\n  req.setQuery(\"cursor\", cursor);\n} else {\n  req.removeQuery(\"cursor\");\n}",
        top_level: false,
    },
    // ── Auth & Crypto ─────────────────────────────────────────────────────────
    SnippetTemplate {
        id: "crypto_hmac_sign",
        label: "HMAC-SHA256 request signing",
        trigger: "hmac",
        category: SnippetCategory::AuthAndCrypto,
        description: "Sign timestamp + method + body with HMAC-SHA256",
        body: "const ts = String(Math.floor(now() / 1000));\nconst secret = vars.require(\"${0:API_SIGNING_SECRET}\");\nconst payload = `${ts}.${req.method}.${req.body || \"\"}`;\nreq.setHeader(\"X-Timestamp\", ts);\nreq.setHeader(\"X-Signature\", crypto.hmacSha256(secret, payload));",
        top_level: false,
    },
    SnippetTemplate {
        id: "crypto_basic_auth",
        label: "Basic Auth header (base64)",
        trigger: "basicAuth",
        category: SnippetCategory::AuthAndCrypto,
        description: "Encode username:password with Base64 for Authorization header",
        body: "const creds = base64.encode(`${vars.require(\"${0:API_USER}\")}:${vars.require(\"API_PASS\")}`);\nreq.setHeader(\"Authorization\", `Basic ${creds}`);",
        top_level: false,
    },
    // ── Directives ────────────────────────────────────────────────────────────
    SnippetTemplate {
        id: "directive_timeout",
        label: "// @timeout 1500",
        trigger: "@timeout",
        category: SnippetCategory::Directives,
        description: "Lower per-hook timeout limit (50–2000 ms)",
        body: "// @timeout ${0:1500}",
        top_level: true,
    },
    SnippetTemplate {
        id: "directive_memory",
        label: "// @memory 32",
        trigger: "@memory",
        category: SnippetCategory::Directives,
        description: "Lower QuickJS runtime memory limit (8–64 MiB)",
        body: "// @memory ${0:32}",
        top_level: true,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::highlight::is_js_posterman_global;

    #[test]
    fn every_highlighted_posterman_global_has_api_doc() {
        let globals = [
            "posterman",
            "beforeEach",
            "afterEach",
            "onError",
            "request",
            "vars",
            "expect",
            "test",
            "fail",
            "log",
            "console",
            "crypto",
            "base64",
            "url",
            "now",
        ];
        for name in globals {
            assert!(
                is_js_posterman_global(name),
                "{name} should be highlighted as a Posterman global"
            );
            assert!(
                lookup_global(name).is_some(),
                "{name} is missing from catalog API_DOCS"
            );
        }
    }

    #[test]
    fn expand_snippet_handles_cursor_placeholder_indent_and_crlf() {
        let expanded = expand_snippet("if (x) {\n  $0\n}", "  ", "\r\n");
        assert_eq!(expanded.text, "if (x) {\r\n    \r\n  }");
        assert_eq!(expanded.select_char_len, 0);
        let prefix: String = expanded
            .text
            .chars()
            .take(expanded.cursor_char_offset)
            .collect();
        assert_eq!(prefix, "if (x) {\r\n    ");

        let selected = expand_snippet("vars.set(\"${0:token}\", val);", "", "\n");
        assert_eq!(selected.text, "vars.set(\"token\", val);");
        let sel: String = selected
            .text
            .chars()
            .skip(selected.cursor_char_offset)
            .take(selected.select_char_len)
            .collect();
        assert_eq!(sel, "token");
    }

    #[test]
    fn request_hook_stub_quotes_special_ids_and_selects_status() {
        let stub = request_hook_stub("create\"user", "", "\n");
        assert!(stub.text.contains("request(\"create\\\"user\", {"));
        assert!(
            stub.text
                .contains("test(\"create\\\"user succeeds\", () => {")
        );
        let sel: String = stub
            .text
            .chars()
            .skip(stub.cursor_char_offset)
            .take(stub.select_char_len)
            .collect();
        assert_eq!(sel, "200");
    }

    #[test]
    fn registered_and_unhooked_request_ids_ignore_comments_and_member_calls() {
        let src = r#"
// request("commented_out", {});
obj.request("member_call", {});
request("login", { after() {} });
request('create_user', { before() {} });
request(`quoted_id`, {});
request(`tmpl_${x}`, {});
"#;
        let reg = registered_request_ids(src);
        assert!(reg.contains("login"));
        assert!(reg.contains("create_user"));
        assert!(reg.contains("quoted_id"));
        assert!(!reg.contains("commented_out"));
        assert!(!reg.contains("member_call"));

        let paired = vec![
            "login".into(),
            "delete_user".into(),
            "create_user".into(),
            "delete_user".into(),
            "list_users".into(),
        ];
        assert_eq!(
            unhooked_request_ids(src, &paired),
            vec!["delete_user".to_owned(), "list_users".to_owned()]
        );
    }
}
