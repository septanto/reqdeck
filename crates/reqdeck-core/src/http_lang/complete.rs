//! Context-aware, pure `.http` completion engine for Raw-mode editing.
//!
//! Operates on UTF-8 byte offsets using `parser::scan_http_lines` and never leaks secret
//! variable or response values (only variable names, cached header names, and cached JSON
//! object keys).

pub use crate::code_editor::completion::{CompletionItem, CompletionKind, CompletionList};
use crate::{
    body::extract_multipart_boundary,
    code_editor::completion::{clamp_byte, finish_list, match_score},
    fs_safe,
    http_lang::catalog::{self, HttpRefSection, expand_snippet},
    parser::{HttpLineKind, scan_http_lines},
    response_ref::ResponseCache,
};
use fuzzy_matcher::skim::SkimMatcherV2;
use std::{
    collections::BTreeSet,
    ops::Range,
    path::{Component, Path, PathBuf},
};

/// External workspace context supplied to [`complete`].
#[derive(Clone, Copy, Debug)]
pub struct HttpCompletionContext<'a> {
    /// Workspace-relative path of the active `.http` file (used for relative `< path` suggestions).
    pub current_file: &'a Path,
    /// Known variable names (session, file `@var`, selected `env/*.env`) — names only, never values.
    pub known_vars: Option<&'a BTreeSet<String>>,
    /// `# @name` request IDs declared in the current `.http` file (in file order).
    pub request_ids: &'a [String],
    /// In-memory session response cache (used only for header names and JSON object keys).
    pub cached_responses: Option<&'a ResponseCache>,
    /// Workspace-relative regular file paths (from `workspace.tree()`), used for `<` / `<@` includes.
    pub workspace_files: &'a [PathBuf],
}

const COMMON_RESPONSE_HEADERS: &[&str] = &[
    "Content-Type",
    "ETag",
    "Location",
    "Set-Cookie",
    "Cache-Control",
    "X-Request-Id",
    "X-Correlation-Id",
    "X-RateLimit-Remaining",
    "Date",
    "Content-Length",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CursorSection<'a> {
    Separator,
    PreambleComment {
        line_start: usize,
        line: &'a str,
    },
    PreambleVariable,
    PreambleBlank,
    RequestLine {
        line_start: usize,
        line: &'a str,
    },
    HeaderComment,
    QueryContinuation,
    Header {
        line_start: usize,
        line: &'a str,
    },
    BodySeparator,
    Body {
        line_start: usize,
        line: &'a str,
        in_multipart_headers: bool,
    },
}

/// Returns `true` when the cursor sits in a position that should auto-open the completion popup
/// after an edit.
pub fn should_auto_trigger(source: &str, cursor_byte: usize) -> bool {
    let cursor = clamp_byte(source, cursor_byte);
    if cursor == 0 {
        return false;
    }

    // 1. Inside `{{...}}` placeholder anywhere in the file (except structural comments).
    let section = locate_cursor_section(source, cursor);
    if !matches!(
        section,
        CursorSection::PreambleComment { .. } | CursorSection::HeaderComment
    ) && find_placeholder_context(source, cursor).is_some()
    {
        return true;
    }

    match section {
        CursorSection::PreambleComment { line_start, line } => {
            preamble_directive_range(line_start, line, cursor).is_some()
        }
        CursorSection::Body {
            line_start,
            line,
            in_multipart_headers,
        } => {
            if in_multipart_headers {
                return header_should_auto_trigger(line_start, line, cursor);
            }
            file_directive_prefix_range(line_start, line, cursor).is_some()
        }
        CursorSection::Header { line_start, line } => {
            header_should_auto_trigger(line_start, line, cursor)
        }
        CursorSection::RequestLine { line_start, line } => {
            let before = &line[..cursor - line_start];
            let trimmed = before.trim_start();
            // Typing the leading method / snippet keyword (>= 2 ASCII letters, no whitespace yet).
            if !trimmed.contains(char::is_whitespace) {
                return trimmed.len() >= 2 && trimmed.bytes().all(|b| b.is_ascii_alphabetic());
            }
            // Typing HTTP version as the 3rd token (`METHOD URL HT`).
            if let Some((ver_start, _)) = request_version_range(line_start, line, cursor) {
                return cursor - ver_start >= 2;
            }
            false
        }
        CursorSection::Separator
        | CursorSection::PreambleVariable
        | CursorSection::PreambleBlank
        | CursorSection::HeaderComment
        | CursorSection::QueryContinuation
        | CursorSection::BodySeparator => false,
    }
}

/// Compute ranked `.http` completions at `cursor_byte` using `ctx`.
pub fn complete(
    source: &str,
    cursor_byte: usize,
    ctx: HttpCompletionContext<'_>,
) -> Option<CompletionList> {
    let cursor = clamp_byte(source, cursor_byte);
    let section = locate_cursor_section(source, cursor);

    // 1. Inside `{{...}}` placeholder (outside structural comments).
    if !matches!(
        section,
        CursorSection::PreambleComment { .. } | CursorSection::HeaderComment
    ) && let Some(ph) = find_placeholder_context(source, cursor)
    {
        return complete_placeholder(ph, ctx);
    }

    match section {
        CursorSection::PreambleComment { line_start, line } => {
            let range = preamble_directive_range(line_start, line, cursor)?;
            let prefix = &source[range.clone()];
            complete_preamble_directives(prefix, range)
        }
        CursorSection::PreambleBlank => complete_methods_and_snippets("", cursor..cursor, true),
        CursorSection::RequestLine { line_start, line } => {
            let before = &line[..cursor - line_start];
            let trimmed = before.trim_start();
            if !trimmed.contains(char::is_whitespace) {
                let start = cursor - trimmed.len();
                return complete_methods_and_snippets(trimmed, start..cursor, false);
            }
            if let Some((ver_start, prefix)) = request_version_range(line_start, line, cursor) {
                return complete_http_versions(prefix, ver_start..cursor);
            }
            None
        }
        CursorSection::Header { line_start, line } => {
            complete_header_line(line_start, line, cursor, false)
        }
        CursorSection::BodySeparator => {
            // Manual Ctrl+Space on blank line after headers: offer common headers + body snippets.
            complete_headers_and_body_snippets(cursor..cursor)
        }
        CursorSection::Body {
            line_start,
            line,
            in_multipart_headers,
        } => {
            if in_multipart_headers {
                return complete_header_line(line_start, line, cursor, true);
            }
            if let Some((range, prefix)) = file_directive_prefix_range(line_start, line, cursor) {
                return complete_workspace_files(prefix, range, ctx);
            }
            let before = &line[..cursor - line_start];
            let trimmed = before.trim_start();
            if !trimmed.contains(char::is_whitespace) {
                let start = cursor - trimmed.len();
                return complete_body_snippets(trimmed, start..cursor);
            }
            None
        }
        CursorSection::Separator
        | CursorSection::PreambleVariable
        | CursorSection::HeaderComment
        | CursorSection::QueryContinuation => None,
    }
}

fn header_should_auto_trigger(line_start: usize, line: &str, cursor: usize) -> bool {
    let before = &line[..cursor - line_start];
    if let Some(colon) = before.find(':') {
        let name = before[..colon].trim();
        let Some(header_doc) = catalog::lookup_header(name) else {
            return false;
        };
        if header_doc.values.is_empty() {
            return false;
        }
        let after_colon = &before[colon + 1..];
        // Trigger right after `: ` or while typing a value prefix (non-empty value).
        return after_colon == " " || !after_colon.trim_start().is_empty();
    }
    let trimmed = before.trim_start();
    trimmed.len() >= 2
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn locate_cursor_section(source: &str, cursor: usize) -> CursorSection<'_> {
    let mut multipart_boundary: Option<String> = None;
    let mut mp_in_headers = false;
    let mut last_kind: Option<HttpLineKind> = None;

    for line in scan_http_lines(source) {
        let line_start = line.offset;
        let line_end = line.offset + line.text.len();
        let stripped = line.text.trim_end_matches(['\r', '\n']);

        match line.kind {
            HttpLineKind::Separator => {
                multipart_boundary = None;
                mp_in_headers = false;
            }
            HttpLineKind::RequestLine => {
                multipart_boundary = None;
                mp_in_headers = false;
            }
            HttpLineKind::Header => {
                if let Some(colon) = line.text.find(':')
                    && line.text[..colon]
                        .trim()
                        .eq_ignore_ascii_case("content-type")
                {
                    let val = line.text[colon + 1..].trim();
                    multipart_boundary =
                        extract_multipart_boundary(&[("Content-Type".to_owned(), val.to_owned())]);
                }
            }
            HttpLineKind::Body => {
                if let Some(boundary) = multipart_boundary.as_deref() {
                    let delim = format!("--{boundary}");
                    let closing = format!("--{boundary}--");
                    if stripped == delim {
                        mp_in_headers = true;
                        if cursor >= line_start && cursor <= line_end {
                            return CursorSection::Separator;
                        }
                        last_kind = Some(line.kind);
                        continue;
                    }
                    if stripped == closing {
                        mp_in_headers = false;
                        if cursor >= line_start && cursor <= line_end {
                            return CursorSection::Separator;
                        }
                        last_kind = Some(line.kind);
                        continue;
                    }
                    if mp_in_headers && stripped.trim().is_empty() {
                        mp_in_headers = false;
                    }
                }
            }
            _ => {}
        }

        let ends_with_nl = line.text.ends_with('\n');
        let in_this_line = if ends_with_nl {
            cursor >= line_start && cursor < line_end
        } else {
            cursor >= line_start && cursor <= line_end
        };

        if in_this_line {
            return match line.kind {
                HttpLineKind::Separator => CursorSection::Separator,
                HttpLineKind::PreambleComment => CursorSection::PreambleComment {
                    line_start,
                    line: stripped,
                },
                HttpLineKind::PreambleVariable => CursorSection::PreambleVariable,
                HttpLineKind::PreambleBlank => CursorSection::PreambleBlank,
                HttpLineKind::RequestLine => CursorSection::RequestLine {
                    line_start,
                    line: stripped,
                },
                HttpLineKind::HeaderComment => CursorSection::HeaderComment,
                HttpLineKind::QueryContinuation => CursorSection::QueryContinuation,
                HttpLineKind::Header => CursorSection::Header {
                    line_start,
                    line: stripped,
                },
                HttpLineKind::BodySeparator => CursorSection::BodySeparator,
                HttpLineKind::Body => CursorSection::Body {
                    line_start,
                    line: stripped,
                    in_multipart_headers: mp_in_headers,
                },
            };
        }

        last_kind = Some(line.kind);
    }

    // Cursor at EOF on a brand-new trailing line after `\n`.
    match last_kind {
        None
        | Some(HttpLineKind::Separator)
        | Some(HttpLineKind::PreambleComment)
        | Some(HttpLineKind::PreambleVariable)
        | Some(HttpLineKind::PreambleBlank) => CursorSection::PreambleBlank,
        Some(HttpLineKind::RequestLine)
        | Some(HttpLineKind::HeaderComment)
        | Some(HttpLineKind::QueryContinuation)
        | Some(HttpLineKind::Header) => CursorSection::Header {
            line_start: cursor,
            line: "",
        },
        Some(HttpLineKind::BodySeparator) | Some(HttpLineKind::Body) => CursorSection::Body {
            line_start: cursor,
            line: "",
            in_multipart_headers: mp_in_headers,
        },
    }
}

struct PlaceholderContext<'a> {
    /// Byte offset right after `{{` (and any leading spaces).
    inner_start: usize,
    /// Text between `inner_start` and `cursor`.
    prefix: &'a str,
    /// Byte offset of `cursor`.
    cursor: usize,
    /// Whether `}}` immediately follows `cursor` on this line (ignoring optional spaces).
    has_closing_braces: bool,
    /// Byte offset immediately after `}}` if `has_closing_braces` is true.
    after_closing_braces: usize,
}

fn find_placeholder_context(source: &str, cursor: usize) -> Option<PlaceholderContext<'_>> {
    let line_start = source[..cursor].rfind('\n').map_or(0, |i| i + 1);
    let before = &source[line_start..cursor];
    let open_rel = before.rfind("{{")?;
    // Make sure there is no `}}` between that `{{` and `cursor`.
    if before[open_rel + 2..].contains("}}") {
        return None;
    }
    let raw_inner_start = line_start + open_rel + 2;
    let raw_prefix = &source[raw_inner_start..cursor];
    let leading_ws = raw_prefix.len() - raw_prefix.trim_start().len();
    let inner_start = raw_inner_start + leading_ws;
    let prefix = &source[inner_start..cursor];

    let line_end = source[cursor..]
        .find('\n')
        .map_or(source.len(), |i| cursor + i);
    let after = &source[cursor..line_end];
    let after_ws = after.len() - after.trim_start().len();
    let (has_closing_braces, after_closing_braces) = if after[after_ws..].starts_with("}}") {
        (true, cursor + after_ws + 2)
    } else {
        (false, cursor)
    };

    Some(PlaceholderContext {
        inner_start,
        prefix,
        cursor,
        has_closing_braces,
        after_closing_braces,
    })
}

fn complete_placeholder(
    ph: PlaceholderContext<'_>,
    ctx: HttpCompletionContext<'_>,
) -> Option<CompletionList> {
    let matcher = SkimMatcherV2::default();
    let leaf_range = if ph.has_closing_braces {
        ph.inner_start..ph.after_closing_braces
    } else {
        ph.inner_start..ph.cursor
    };

    // 1. Explicit OS env prefix `{{$env.`: do not enumerate OS env vars.
    if ph.prefix.starts_with("$env.") {
        return None;
    }

    // 2. Response-reference chain inside `{{...}}`.
    if let Some((target_file_opt, req_id, after_dot)) = split_response_chain(ph.prefix, ctx) {
        let target_file = target_file_opt.as_deref().unwrap_or(ctx.current_file);

        // 2a. `<target>.response.headers.<hdr_prefix>`
        if let Some(hdr_prefix) = after_dot.strip_prefix("response.headers.") {
            let seg_start = ph.cursor - hdr_prefix.len();
            let replace_range = if ph.has_closing_braces {
                seg_start..ph.after_closing_braces
            } else {
                seg_start..ph.cursor
            };
            let mut scored = Vec::new();
            let mut seen = BTreeSet::new();

            if let Some(cache) = ctx.cached_responses
                && let Some(resp) = cache.get(target_file, &req_id)
            {
                for (name, _) in &resp.headers {
                    let lower = name.to_ascii_lowercase();
                    if !seen.insert(lower) {
                        continue;
                    }
                    let Some(score) = match_score(&matcher, name, hdr_prefix) else {
                        continue;
                    };
                    let insert = format!("{name}}}}}");
                    scored.push((
                        score + 300,
                        CompletionItem {
                            label: name.clone(),
                            kind: CompletionKind::Header,
                            detail: "cached header".to_owned(),
                            doc: format!("Header present on cached `#{req_id}` response."),
                            cursor_byte_offset: insert.len(),
                            select_byte_len: 0,
                            insert_text: insert,
                        },
                    ));
                }
            }
            for &name in COMMON_RESPONSE_HEADERS {
                if !seen.insert(name.to_ascii_lowercase()) {
                    continue;
                }
                let Some(score) = match_score(&matcher, name, hdr_prefix) else {
                    continue;
                };
                let insert = format!("{name}}}}}");
                scored.push((
                    score,
                    CompletionItem {
                        label: name.to_owned(),
                        kind: CompletionKind::Header,
                        detail: "response header".to_owned(),
                        doc: format!("Response header `{name}`."),
                        cursor_byte_offset: insert.len(),
                        select_byte_len: 0,
                        insert_text: insert,
                    },
                ));
            }
            return finish_list(replace_range, scored);
        }

        // 2b. `<target>.response.body.<json_path>`
        if let Some(body_path) = after_dot.strip_prefix("response.body.") {
            let (parent_path, key_prefix) = match body_path.rfind('.') {
                Some(dot) => (&body_path[..dot], &body_path[dot + 1..]),
                None => ("", body_path),
            };
            let seg_start = ph.cursor - key_prefix.len();
            let cached_keys =
                cached_json_object_keys(ctx.cached_responses, target_file, &req_id, parent_path);
            let mut scored = Vec::new();
            for (key, is_container) in cached_keys {
                let Some(score) = match_score(&matcher, &key, key_prefix) else {
                    continue;
                };
                if is_container {
                    // Keep cursor inside `{{...}}` for further drilling (`key.`).
                    let insert = format!("{key}.");
                    scored.push((
                        score + 100,
                        CompletionItem {
                            label: key,
                            kind: CompletionKind::Property,
                            detail: "JSON object".to_owned(),
                            doc: format!("Nested object key in cached `#{req_id}` JSON response."),
                            cursor_byte_offset: insert.len(),
                            select_byte_len: 0,
                            insert_text: insert,
                        },
                    ));
                } else {
                    let insert = if ph.has_closing_braces {
                        key.clone()
                    } else {
                        format!("{key}}}}}")
                    };
                    scored.push((
                        score + 100,
                        CompletionItem {
                            label: key,
                            kind: CompletionKind::Property,
                            detail: "JSON field".to_owned(),
                            doc: format!("Key in cached `#{req_id}` JSON response (value hidden)."),
                            cursor_byte_offset: insert.len(),
                            select_byte_len: 0,
                            insert_text: insert,
                        },
                    ));
                }
            }
            return finish_list(seg_start..ph.cursor, scored);
        }

        // 2c. `<target>.response.<selector>`
        if let Some(sel_prefix) = after_dot.strip_prefix("response.") {
            let seg_start = ph.cursor - sel_prefix.len();
            let replace_range = if ph.has_closing_braces {
                seg_start..ph.after_closing_braces
            } else {
                seg_start..ph.cursor
            };
            let mut scored = Vec::new();
            let candidates: &[(&str, &str, &str, bool)] = &[
                (
                    "body.",
                    "JSON body path",
                    "Extract a JSON field from the response body",
                    true,
                ),
                (
                    "body",
                    "raw body",
                    "Insert the full raw response body text",
                    false,
                ),
                (
                    "headers.",
                    "response header",
                    "Read a response header (case-insensitive)",
                    true,
                ),
                (
                    "status",
                    "status code",
                    "Numeric HTTP status code of the response",
                    false,
                ),
            ];
            for &(label, detail, doc, is_chain) in candidates {
                let Some(score) = match_score(&matcher, label, sel_prefix) else {
                    continue;
                };
                let (insert, caret) = if is_chain {
                    if ph.has_closing_braces {
                        (format!("{label}}}}}"), label.len())
                    } else {
                        (label.to_owned(), label.len())
                    }
                } else {
                    let s = format!("{label}}}}}");
                    let len = s.len();
                    (s, len)
                };
                scored.push((
                    score,
                    CompletionItem {
                        label: label.to_owned(),
                        kind: CompletionKind::Property,
                        detail: detail.to_owned(),
                        doc: doc.to_owned(),
                        insert_text: insert,
                        cursor_byte_offset: caret,
                        select_byte_len: 0,
                    },
                ));
            }
            return finish_list(replace_range, scored);
        }

        // 2d. `<target>.<res_prefix>` (before `.response.` is complete):
        // Fall through to section 3 so dotted variable names (e.g. `@api.url`) are offered
        // alongside `<id>.response.` instead of being shadowed.
    }

    // 3. Top-level inside `{{<prefix>`: known variables, `$env.`, `# @name` refs, cached cross-file refs.
    let mut scored = Vec::new();
    let prefix = ph.prefix;

    if let Some(known) = ctx.known_vars {
        for name in known {
            let Some(score) = match_score(&matcher, name, prefix) else {
                continue;
            };
            let insert = format!("{name}}}}}");
            scored.push((
                score + 300,
                CompletionItem {
                    label: name.clone(),
                    kind: CompletionKind::Variable,
                    detail: "variable".to_owned(),
                    doc: "Known variable from session, file @var, or selected environment."
                        .to_owned(),
                    cursor_byte_offset: insert.len(),
                    select_byte_len: 0,
                    insert_text: insert,
                },
            ));
        }
    }

    // Explicit OS process env prefix `$env.` (does not close `}}` so user types NAME right away).
    if let Some(score) = match_score(&matcher, "$env.", prefix) {
        let insert = if ph.has_closing_braces {
            "$env.".to_owned()
        } else {
            "$env.}}".to_owned()
        };
        scored.push((
            score + 100,
            CompletionItem {
                label: "$env.".to_owned(),
                kind: CompletionKind::Directive,
                detail: "OS process env".to_owned(),
                doc: "Explicitly reference an OS process environment variable (`{{$env.NAME}}`)."
                    .to_owned(),
                cursor_byte_offset: "$env.".len(),
                select_byte_len: 0,
                insert_text: insert,
            },
        ));
    }

    // Local `# @name` request IDs -> `<id>.response.`
    let mut seen_local = BTreeSet::new();
    for id in ctx.request_ids {
        if !seen_local.insert(id.as_str()) {
            continue;
        }
        let label = format!("{id}.response.");
        let Some(score) = match_score(&matcher, &label, prefix) else {
            continue;
        };
        let insert = if ph.has_closing_braces {
            label.clone()
        } else {
            format!("{label}}}}}")
        };
        let cached = ctx
            .cached_responses
            .is_some_and(|c| c.contains(ctx.current_file, id));
        scored.push((
            score + 200,
            CompletionItem {
                label,
                kind: CompletionKind::RequestId,
                detail: if cached {
                    "cached # @name".to_owned()
                } else {
                    "# @name".to_owned()
                },
                doc: format!("Chain from request `# @name {id}` in this file."),
                cursor_byte_offset: id.len() + ".response.".len(),
                select_byte_len: 0,
                insert_text: insert,
            },
        ));
    }

    // Cached cross-file responses -> `<file>#<id>.response.`
    if let Some(cache) = ctx.cached_responses {
        for (path, id, _) in cache.iter() {
            if path == ctx.current_file {
                continue;
            }
            let posix = fs_safe::format_posix_path(path);
            let label = format!("{posix}#{id}.response.");
            let Some(score) = match_score(&matcher, &label, prefix) else {
                continue;
            };
            let insert = if ph.has_closing_braces {
                label.clone()
            } else {
                format!("{label}}}}}")
            };
            scored.push((
                score + 150,
                CompletionItem {
                    label,
                    kind: CompletionKind::RequestId,
                    detail: "cached cross-file".to_owned(),
                    doc: format!("Chain from cached `{posix}#{id}` response."),
                    cursor_byte_offset: posix.len() + 1 + id.len() + ".response.".len(),
                    select_byte_len: 0,
                    insert_text: insert,
                },
            ));
        }
    }

    // Because leaf variable items close `}}` while chain items keep `}}` after caret,
    // use `leaf_range` when `has_closing_braces` only if all items include `}}`!
    // Normalize: make chain items include `}}` in `insert_text` when `has_closing_braces` so
    // every item in this list shares `leaf_range` cleanly.
    if ph.has_closing_braces {
        for (_, item) in &mut scored {
            if !item.insert_text.ends_with("}}") {
                item.insert_text.push_str("}}");
            }
        }
    }

    finish_list(leaf_range, scored)
}

/// If `prefix` inside `{{...}}` is `<id>.<rest>` or `<file>#<id>.<rest>` where `<id>` is a known
/// request ID (local or cached), returns `(optional_file_path, request_id, rest_after_first_dot)`.
fn split_response_chain<'a>(
    prefix: &'a str,
    ctx: HttpCompletionContext<'_>,
) -> Option<(Option<PathBuf>, String, &'a str)> {
    if let Some((file_part, after_hash)) = prefix.split_once('#')
        && crate::response_ref::is_cross_file_hash_prefix(file_part)
    {
        let (id, rest) = after_hash.split_once('.')?;
        if !crate::response_ref::is_valid_request_id(id) {
            return None;
        }
        let decoded = fs_safe::decode_posix_relative(file_part)?;
        return Some((Some(decoded), id.to_owned(), rest));
    }
    let (id, rest) = prefix.split_once('.')?;
    let known_local = ctx.request_ids.iter().any(|r| r == id);
    let known_cached = ctx
        .cached_responses
        .is_some_and(|c| c.contains(ctx.current_file, id));
    if known_local || known_cached {
        Some((None, id.to_owned(), rest))
    } else {
        None
    }
}

/// Inspect a cached JSON (including UTF-8 BOM-prefixed) or YAML response body and return child
/// object `(key, is_nested_object)` pairs at `parent_path` (e.g. `""`, `"$"`, `"data"`,
/// `"$.data.user"`). Never exposes response values.
fn cached_json_object_keys(
    cache: Option<&ResponseCache>,
    target_file: &Path,
    request_id: &str,
    parent_path: &str,
) -> Vec<(String, bool)> {
    let Some(resp) = cache.and_then(|c| c.get(target_file, request_id)) else {
        return Vec::new();
    };
    let Ok(root) = crate::response_ref::parse_cached_structured_body(resp, request_id) else {
        return Vec::new();
    };
    let mut current = &root;
    if !parent_path.is_empty() {
        for seg in parent_path.split('.') {
            if seg.is_empty() || seg == "$" {
                continue;
            }
            match current {
                serde_json::Value::Object(map) => {
                    let Some(next) = map.get(seg) else {
                        return Vec::new();
                    };
                    current = next;
                }
                _ => return Vec::new(),
            }
        }
    }
    let serde_json::Value::Object(map) = current else {
        return Vec::new();
    };
    map.iter()
        .map(|(k, v)| (k.clone(), v.is_object()))
        .collect()
}

fn preamble_directive_range(line_start: usize, line: &str, cursor: usize) -> Option<Range<usize>> {
    let before = &line[..cursor - line_start];
    let trimmed = before.trim_start();
    let after_comment = trimmed
        .strip_prefix('#')
        .or_else(|| trimmed.strip_prefix("//"))?;
    let after_ws = after_comment.trim_start();
    if !after_ws.starts_with('@') || after_ws.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }
    let at_offset = cursor - after_ws.len();
    Some(at_offset..cursor)
}

fn complete_preamble_directives(
    prefix: &str,
    replace_range: Range<usize>,
) -> Option<CompletionList> {
    let matcher = SkimMatcherV2::default();
    let doc = catalog::lookup_syntax("@name")?;
    let score = match_score(&matcher, "@name", prefix)?;
    let expanded = expand_snippet("@name ${0:request_id}", "", "\n");
    let (cursor_byte_offset, select_byte_len) = expanded.cursor_byte_span();
    finish_list(
        replace_range,
        vec![(
            score,
            CompletionItem {
                label: "@name".to_owned(),
                kind: CompletionKind::Directive,
                detail: "# @name <id>".to_owned(),
                doc: doc.summary.to_owned(),
                insert_text: expanded.text,
                cursor_byte_offset,
                select_byte_len,
            },
        )],
    )
}

fn request_version_range(line_start: usize, line: &str, cursor: usize) -> Option<(usize, &str)> {
    let before = &line[..cursor - line_start];
    let mut parts = before.split_whitespace();
    let _first = parts.next()?;
    let _second = parts.next()?;
    // Either cursor is after `METHOD URL ` (0-char 3rd token) or inside the 3rd token.
    let third = parts.next();
    if parts.next().is_some() {
        return None;
    }
    if let Some(ver) = third {
        if before.ends_with(char::is_whitespace) {
            return None;
        }
        Some((cursor - ver.len(), ver))
    } else if before.ends_with(char::is_whitespace) {
        // Only offer version after a full URL token (`_second`), not after `GET `.
        Some((cursor, ""))
    } else {
        None
    }
}

fn complete_http_versions(prefix: &str, replace_range: Range<usize>) -> Option<CompletionList> {
    let matcher = SkimMatcherV2::default();
    let mut scored = Vec::new();
    for &(ver, desc) in catalog::all_http_versions() {
        let Some(score) = match_score(&matcher, ver, prefix) else {
            continue;
        };
        scored.push((
            score,
            CompletionItem {
                label: ver.to_owned(),
                kind: CompletionKind::Keyword,
                detail: "HTTP version".to_owned(),
                doc: desc.to_owned(),
                insert_text: ver.to_owned(),
                cursor_byte_offset: ver.len(),
                select_byte_len: 0,
            },
        ));
    }
    finish_list(replace_range, scored)
}

fn complete_header_line(
    line_start: usize,
    line: &str,
    cursor: usize,
    multipart_only: bool,
) -> Option<CompletionList> {
    let before = &line[..cursor - line_start];
    if let Some(colon) = before.find(':') {
        let name = before[..colon].trim();
        let after_colon = &before[colon + 1..];
        let trimmed_val = after_colon.trim_start();
        let val_start = cursor - trimmed_val.len();
        return complete_header_values(name, trimmed_val, val_start..cursor);
    }

    let trimmed = before.trim_start();
    let start = cursor - trimmed.len();
    let after_cursor = &line[cursor - line_start..];
    let has_colon_after = after_cursor.trim_start().starts_with(':');
    complete_header_names(trimmed, start..cursor, has_colon_after, multipart_only)
}

fn complete_header_names(
    prefix: &str,
    replace_range: Range<usize>,
    has_colon_after: bool,
    multipart_only: bool,
) -> Option<CompletionList> {
    let matcher = SkimMatcherV2::default();
    let mut scored = Vec::new();
    for doc in catalog::all_headers() {
        if multipart_only && !matches!(doc.name, "Content-Disposition" | "Content-Type") {
            continue;
        }
        let Some(score) = match_score(&matcher, doc.name, prefix) else {
            continue;
        };
        let insert_text = if has_colon_after {
            doc.name.to_owned()
        } else {
            format!("{}: ", doc.name)
        };
        scored.push((
            score,
            CompletionItem {
                label: doc.name.to_owned(),
                kind: CompletionKind::Header,
                detail: doc.example.to_owned(),
                doc: doc.summary.to_owned(),
                cursor_byte_offset: insert_text.len(),
                select_byte_len: 0,
                insert_text,
            },
        ));
    }
    finish_list(replace_range, scored)
}

fn complete_header_values(
    header_name: &str,
    prefix: &str,
    replace_range: Range<usize>,
) -> Option<CompletionList> {
    let doc = catalog::lookup_header(header_name)?;
    if doc.values.is_empty() {
        return None;
    }
    let matcher = SkimMatcherV2::default();
    let mut scored = Vec::new();
    for &(val, desc) in doc.values {
        let Some(score) = match_score(&matcher, val, prefix) else {
            continue;
        };
        scored.push((
            score,
            CompletionItem {
                label: val.to_owned(),
                kind: CompletionKind::Value,
                detail: header_name.to_owned(),
                doc: desc.to_owned(),
                insert_text: val.to_owned(),
                cursor_byte_offset: val.len(),
                select_byte_len: 0,
            },
        ));
    }
    finish_list(replace_range, scored)
}

fn complete_methods_and_snippets(
    prefix: &str,
    replace_range: Range<usize>,
    include_directives: bool,
) -> Option<CompletionList> {
    let matcher = SkimMatcherV2::default();
    let mut scored = Vec::new();

    for doc in catalog::all_syntax_docs() {
        if doc.section != HttpRefSection::Methods {
            continue;
        }
        let Some(score) = match_score(&matcher, doc.name, prefix) else {
            continue;
        };
        let insert = format!("{} ", doc.name);
        scored.push((
            score + 200,
            CompletionItem {
                label: doc.name.to_owned(),
                kind: CompletionKind::Method,
                detail: doc.signature.to_owned(),
                doc: doc.summary.to_owned(),
                cursor_byte_offset: insert.len(),
                select_byte_len: 0,
                insert_text: insert,
            },
        ));
    }

    for snippet in catalog::all_snippets() {
        if !include_directives && !snippet.top_level {
            continue;
        }
        let trigger_score = match_score(&matcher, snippet.trigger, prefix);
        let label_score = match_score(&matcher, snippet.label, prefix);
        let Some(score) = trigger_score.into_iter().chain(label_score).max() else {
            continue;
        };
        let expanded = expand_snippet(snippet.body, "", "\n");
        let (cursor_byte_offset, select_byte_len) = expanded.cursor_byte_span();
        scored.push((
            score + 100,
            CompletionItem {
                label: snippet.trigger.to_owned(),
                kind: CompletionKind::Snippet,
                detail: snippet.label.to_owned(),
                doc: snippet.description.to_owned(),
                insert_text: expanded.text,
                cursor_byte_offset,
                select_byte_len,
            },
        ));
    }

    finish_list(replace_range, scored)
}

fn complete_headers_and_body_snippets(replace_range: Range<usize>) -> Option<CompletionList> {
    let mut scored = Vec::new();
    for doc in catalog::all_headers() {
        let insert = format!("{}: ", doc.name);
        scored.push((
            200,
            CompletionItem {
                label: doc.name.to_owned(),
                kind: CompletionKind::Header,
                detail: doc.example.to_owned(),
                doc: doc.summary.to_owned(),
                cursor_byte_offset: insert.len(),
                select_byte_len: 0,
                insert_text: insert,
            },
        ));
    }
    for snippet in catalog::all_snippets()
        .iter()
        .filter(|s| s.category == catalog::HttpSnippetCategory::BodyAndFiles)
    {
        let expanded = expand_snippet(snippet.body, "", "\n");
        let (cursor_byte_offset, select_byte_len) = expanded.cursor_byte_span();
        scored.push((
            100,
            CompletionItem {
                label: snippet.trigger.to_owned(),
                kind: CompletionKind::Snippet,
                detail: snippet.label.to_owned(),
                doc: snippet.description.to_owned(),
                insert_text: expanded.text,
                cursor_byte_offset,
                select_byte_len,
            },
        ));
    }
    finish_list(replace_range, scored)
}

fn complete_body_snippets(prefix: &str, replace_range: Range<usize>) -> Option<CompletionList> {
    let matcher = SkimMatcherV2::default();
    let mut scored = Vec::new();
    for snippet in catalog::all_snippets()
        .iter()
        .filter(|s| s.category == catalog::HttpSnippetCategory::BodyAndFiles)
    {
        let trigger_score = match_score(&matcher, snippet.trigger, prefix);
        let label_score = match_score(&matcher, snippet.label, prefix);
        let Some(score) = trigger_score.into_iter().chain(label_score).max() else {
            continue;
        };
        let expanded = expand_snippet(snippet.body, "", "\n");
        let (cursor_byte_offset, select_byte_len) = expanded.cursor_byte_span();
        scored.push((
            score,
            CompletionItem {
                label: snippet.trigger.to_owned(),
                kind: CompletionKind::Snippet,
                detail: snippet.label.to_owned(),
                doc: snippet.description.to_owned(),
                insert_text: expanded.text,
                cursor_byte_offset,
                select_byte_len,
            },
        ));
    }
    finish_list(replace_range, scored)
}

fn file_directive_prefix_range(
    line_start: usize,
    line: &str,
    cursor: usize,
) -> Option<(Range<usize>, &str)> {
    let before = &line[..cursor - line_start];
    let trimmed = before.trim_start();
    let rest = trimmed
        .strip_prefix("<@")
        .or_else(|| trimmed.strip_prefix('<'))?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let path_prefix = rest.trim_start();
    let start = cursor - path_prefix.len();
    Some((start..cursor, path_prefix))
}

fn complete_workspace_files(
    prefix: &str,
    replace_range: Range<usize>,
    ctx: HttpCompletionContext<'_>,
) -> Option<CompletionList> {
    let matcher = SkimMatcherV2::default();
    let base_dir = ctx.current_file.parent().unwrap_or_else(|| Path::new(""));
    let mut scored = Vec::new();

    for path in ctx.workspace_files {
        if path.as_path() == ctx.current_file || crate::env::is_env_file_path(path) {
            continue;
        }
        let rel = format_relative_posix(base_dir, path);
        let Some(score) = match_score(&matcher, &rel, prefix) else {
            continue;
        };
        scored.push((
            score,
            CompletionItem {
                label: rel.clone(),
                kind: CompletionKind::FilePath,
                detail: "workspace file".to_owned(),
                doc: format!(
                    "Include `{}` relative to this `.http` file.",
                    fs_safe::format_posix_path(path)
                ),
                cursor_byte_offset: rel.len(),
                select_byte_len: 0,
                insert_text: rel,
            },
        ));
    }
    finish_list(replace_range, scored)
}

fn format_relative_posix(base_dir: &Path, target: &Path) -> String {
    let base_parts: Vec<&std::ffi::OsStr> = base_dir
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s),
            _ => None,
        })
        .collect();
    let target_parts: Vec<&std::ffi::OsStr> = target
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s),
            _ => None,
        })
        .collect();

    let mut common = 0;
    while common < base_parts.len()
        && common < target_parts.len()
        && base_parts[common] == target_parts[common]
    {
        common += 1;
    }

    let mut segments = Vec::new();
    let ups = base_parts.len() - common;
    if ups == 0 {
        segments.push(".".to_owned());
    } else {
        for _ in 0..ups {
            segments.push("..".to_owned());
        }
    }
    for part in &target_parts[common..] {
        segments.push(part.to_string_lossy().into_owned());
    }
    segments.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::response_ref::CachedResponse;

    fn base_ctx<'a>(
        known: Option<&'a BTreeSet<String>>,
        ids: &'a [String],
        cache: Option<&'a ResponseCache>,
        files: &'a [PathBuf],
    ) -> HttpCompletionContext<'a> {
        HttpCompletionContext {
            current_file: Path::new("api/users.http"),
            known_vars: known,
            request_ids: ids,
            cached_responses: cache,
            workspace_files: files,
        }
    }

    #[test]
    fn placeholder_completions_cover_vars_env_and_response_chains_without_values() {
        let known: BTreeSet<String> = ["baseUrl".into(), "api_secret".into()]
            .into_iter()
            .collect();
        let ids = vec!["login".into()];
        let mut cache = ResponseCache::default();
        cache.insert(
            PathBuf::from("api/users.http"),
            "login".into(),
            CachedResponse {
                status: 200,
                headers: vec![("X-Session-Id".into(), "TOP_SECRET_VALUE".into())],
                body: br#"{"user":{"id":42,"token":"SUPER_SECRET"}}"#.to_vec(),
            },
        );
        let ctx = base_ctx(Some(&known), &ids, Some(&cache), &[]);

        // Auto-paired `{{|}}` offers variables, `$env.`, and `# @name` response ref.
        let src = "GET {{}}/users";
        let cursor = src.find("}}").unwrap();
        assert!(should_auto_trigger(src, cursor));
        let list = complete(src, cursor, ctx).unwrap();
        assert_eq!(list.replace_range, cursor..(cursor + 2));
        let labels: Vec<&str> = list.items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels.contains(&"baseUrl"));
        assert!(labels.contains(&"api_secret"));
        assert!(labels.contains(&"$env."));
        assert!(labels.contains(&"login.response."));
        // Never leaks any secret value anywhere in labels/detail/doc/insert_text.
        for item in &list.items {
            assert!(!item.doc.contains("SUPER_SECRET"));
            assert!(!item.insert_text.contains("SUPER_SECRET"));
            assert!(!item.doc.contains("TOP_SECRET_VALUE"));
        }

        // Leaf variable places caret AFTER `}}`.
        let base_item = list.items.iter().find(|i| i.label == "baseUrl").unwrap();
        assert_eq!(base_item.insert_text, "baseUrl}}");
        assert_eq!(base_item.cursor_byte_offset, "baseUrl}}".len());

        // Chain item places caret BEFORE `}}`.
        let chain_item = list
            .items
            .iter()
            .find(|i| i.label == "login.response.")
            .unwrap();
        assert_eq!(chain_item.insert_text, "login.response.}}");
        assert_eq!(chain_item.cursor_byte_offset, "login.response.".len());

        // `{{login.response.|}}` offers `body.`, `body`, `headers.`, `status`.
        let src_sel = "GET {{login.response.}}";
        let c_sel = src_sel.find("}}").unwrap();
        let sel_list = complete(src_sel, c_sel, ctx).unwrap();
        let sel_labels: Vec<&str> = sel_list.items.iter().map(|i| i.label.as_str()).collect();
        assert!(sel_labels.contains(&"body."));
        assert!(sel_labels.contains(&"headers."));
        assert!(sel_labels.contains(&"status"));

        // `{{login.response.body.user.|}}` offers nested JSON keys (`id`, `token`), never values.
        let src_json = "Authorization: Bearer {{login.response.body.user.}}";
        let c_json = src_json.find("}}").unwrap();
        let json_list = complete(src_json, c_json, ctx).unwrap();
        let json_labels: Vec<&str> = json_list.items.iter().map(|i| i.label.as_str()).collect();
        assert!(json_labels.contains(&"id"));
        assert!(json_labels.contains(&"token"));
        assert!(json_list
            .items
            .iter()
            .all(|i| !i.doc.contains("SUPER_SECRET") && !i.insert_text.contains("SUPER_SECRET")));

        // Cached YAML and BOM-prefixed JSON responses expose nested keys without leaking values.
        let mut structured_cache = ResponseCache::default();
        structured_cache.insert(
            PathBuf::from("api/users.http"),
            "yaml_login".into(),
            CachedResponse {
                status: 200,
                headers: vec![("Content-Type".into(), "application/yaml".into())],
                body: b"user:\n  token: YAML_SECRET\n  id: 7\n".to_vec(),
            },
        );
        structured_cache.insert(
            PathBuf::from("api/users.http"),
            "bom_login".into(),
            CachedResponse {
                status: 200,
                headers: vec![("Content-Type".into(), "application/json".into())],
                body: "\u{feff}{\"user\":{\"token\":\"BOM_SECRET\",\"id\":8}}"
                    .as_bytes()
                    .to_vec(),
            },
        );
        let structured_ids = vec!["yaml_login".into(), "bom_login".into()];
        let structured_ctx = base_ctx(None, &structured_ids, Some(&structured_cache), &[]);
        for (expr, secret) in [
            ("GET {{yaml_login.response.body.user.}}", "YAML_SECRET"),
            ("GET {{bom_login.response.body.user.}}", "BOM_SECRET"),
        ] {
            let c = expr.find("}}").unwrap();
            let list = complete(expr, c, structured_ctx).unwrap();
            let labels: Vec<&str> = list.items.iter().map(|i| i.label.as_str()).collect();
            assert!(labels.contains(&"token"), "{expr}: {labels:?}");
            assert!(labels.contains(&"id"), "{expr}: {labels:?}");
            assert!(
                list.items
                    .iter()
                    .all(|i| !i.doc.contains(secret) && !i.insert_text.contains(secret)),
                "{expr} leaked secret"
            );
        }

        // `{{login.response.headers.|}}` prioritizes cached response header names.
        let src_hdr = "X-Trace: {{login.response.headers.}}";
        let c_hdr = src_hdr.find("}}").unwrap();
        let hdr_list = complete(src_hdr, c_hdr, ctx).unwrap();
        assert_eq!(hdr_list.items[0].label, "X-Session-Id");
        assert!(
            hdr_list
                .items
                .iter()
                .all(|i| !i.doc.contains("TOP_SECRET_VALUE"))
        );

        // `{{$env.` does not enumerate OS env vars.
        let src_env = "X-Key: {{$env.}}";
        let c_env = src_env.find("}}").unwrap();
        assert!(complete(src_env, c_env, ctx).is_none());
    }

    #[test]
    fn header_names_values_methods_versions_directives_and_files_complete() {
        let files = vec![
            PathBuf::from("api/users.http"),
            PathBuf::from("api/payload.json"),
            PathBuf::from("fixtures/logo.png"),
        ];
        let ctx = base_ctx(None, &[], None, &files);

        // Method completion on request line start.
        let m_src = "PO";
        assert!(should_auto_trigger(m_src, m_src.len()));
        let m_list = complete(m_src, m_src.len(), ctx).unwrap();
        assert_eq!(m_list.items[0].label, "POST");
        assert_eq!(m_list.items[0].insert_text, "POST ");

        // Does NOT auto-trigger while typing a URL path.
        let url_src = "GET https://api.example.com/users";
        assert!(!should_auto_trigger(url_src, url_src.len()));

        // HTTP version completion after URL + space.
        let ver_src = "GET https://api.test/users HT";
        assert!(should_auto_trigger(ver_src, ver_src.len()));
        let ver_list = complete(ver_src, ver_src.len(), ctx).unwrap();
        assert!(ver_list.items.iter().any(|i| i.label == "HTTP/1.1"));

        // Header name completion appends `: `.
        let h_src = "GET https://api.test\nAuth";
        assert!(should_auto_trigger(h_src, h_src.len()));
        let h_list = complete(h_src, h_src.len(), ctx).unwrap();
        assert_eq!(h_list.items[0].label, "Authorization");
        assert_eq!(h_list.items[0].insert_text, "Authorization: ");

        // Header value completion for Content-Type.
        let hv_src = "POST https://api.test\nContent-Type: ";
        assert!(should_auto_trigger(hv_src, hv_src.len()));
        let hv_list = complete(hv_src, hv_src.len(), ctx).unwrap();
        assert!(hv_list.items.iter().any(|i| i.label == "application/json"));

        // Preamble `# @` directive completion.
        let dir_src = "### Login\n# @na";
        assert!(should_auto_trigger(dir_src, dir_src.len()));
        let dir_list = complete(dir_src, dir_src.len(), ctx).unwrap();
        assert_eq!(dir_list.items[0].label, "@name");
        assert_eq!(dir_list.items[0].insert_text, "@name request_id");

        // Body `< ` workspace-relative file completion (excluding current file and `env/*.env`).
        let files_with_env = vec![
            PathBuf::from("api/users.http"),
            PathBuf::from("api/payload.json"),
            PathBuf::from("fixtures/logo.png"),
            PathBuf::from("env/prod.env"),
        ];
        let env_ctx = base_ctx(None, &[], None, &files_with_env);
        let f_src = "POST https://api.test/upload\n\n< ";
        assert!(should_auto_trigger(f_src, f_src.len()));
        let f_list = complete(f_src, f_src.len(), env_ctx).unwrap();
        let f_labels: Vec<&str> = f_list.items.iter().map(|i| i.label.as_str()).collect();
        assert!(f_labels.contains(&"./payload.json"));
        assert!(f_labels.contains(&"../fixtures/logo.png"));
        assert!(!f_labels.contains(&"./users.http"));
        assert!(!f_labels.iter().any(|l| l.contains("prod.env")));

        // Dotted variable `@api.url` is not shadowed by `# @name api`.
        let dotted_vars: BTreeSet<String> = ["api.url".into()].into_iter().collect();
        let api_ids = vec!["api".into()];
        let dotted_ctx = base_ctx(Some(&dotted_vars), &api_ids, None, &[]);
        let dotted_src = "GET {{api.}}";
        let dotted_cur = dotted_src.find("}}").unwrap();
        let dotted_list = complete(dotted_src, dotted_cur, dotted_ctx).unwrap();
        let dotted_labels: Vec<&str> = dotted_list.items.iter().map(|i| i.label.as_str()).collect();
        assert!(dotted_labels.contains(&"api.url"));
        assert!(dotted_labels.contains(&"api.response."));
    }
}
