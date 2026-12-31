use super::{Blocked, HookSlot, NotEditableReason, RequestHooks, Scan, SlotState};
use crate::{
    highlight::{TokenKind, is_js_ident_start, js_lex_strict, possible_js_regex_end},
    script::{
        catalog::decode_simple_js_string,
        tokens::{ObjectEntry, Tok, object_entries, tok_is, tokenize_non_trivia},
    },
};
use std::ops::Range;

/// Byte offset of the first syntax error QuickJS reports.
#[cfg(feature = "scripting")]
pub(super) fn syntax_error_at(source: &str) -> Option<usize> {
    let mut diags = Vec::new();
    crate::script::diagnostics::check_syntax_compile_only(source, "", &mut diags);
    let line = diags.first()?.line;
    let index = crate::code_editor::LineIndex::from_text(source);
    Some(index.line_start(line - 1).unwrap_or(0))
}

pub(super) fn scan(source: &str) -> std::result::Result<Scan, Blocked> {
    if let Some(at) = source.find('\0') {
        return Err(Blocked::new(NotEditableReason::InvalidScript, at));
    }
    // Buffers use `\n` only. These end a line in JavaScript but not in our lexer, so a comment
    // could hide code from it.
    if let Some(at) = source.find(['\r', '\u{2028}', '\u{2029}']) {
        return Err(Blocked::new(NotEditableReason::AmbiguousScript, at));
    }
    let lex = js_lex_strict(source);
    let tokens = tokenize_non_trivia(source, &lex.spans);
    // Checked first, because a misread regex can also look like an unclosed string.
    if let Some(at) = ambiguous_slash(source, &tokens).or(lex.ambiguous_template_slash) {
        return Err(Blocked::new(NotEditableReason::AmbiguousScript, at));
    }
    if let Some(at) = lex.unterminated {
        return Err(Blocked::new(NotEditableReason::InvalidScript, at));
    }
    let (pairs, open_for_close) =
        match_brackets(&tokens).map_err(|at| Blocked::new(NotEditableReason::InvalidScript, at))?;

    let mut requests: Vec<RequestHooks> = Vec::new();
    // Token ranges that can't register a request while the script loads: `request` calls
    // already read, and the bodies of hooks.
    let mut inert: Vec<Range<usize>> = Vec::new();
    let (mut before_each, mut after_each) = (false, false);
    let mut i = 0;
    while i < tokens.len() {
        let is_call = tok_is(&tokens, i + 1, "(")
            && !(i > 0 && tokens[i - 1].is("."))
            && !touches_non_ascii(&tokens, i)
            && is_statement_start(source, &tokens, &open_for_close, i);
        if is_call && tokens[i].is("request") {
            if let Some(request) = parse_registration(&tokens, &pairs, i, &mut inert) {
                match requests.iter_mut().find(|other| other.id == request.id) {
                    Some(other) => {
                        other.blocked = Some(Blocked::new(
                            NotEditableReason::DuplicateRequest,
                            tokens[i].start,
                        ));
                    }
                    None => requests.push(request),
                }
                inert.push(i..i + 3);
            }
        } else if is_call
            && ["beforeEach", "afterEach", "onError"]
                .iter()
                .any(|name| tokens[i].is(name))
        {
            before_each |= tokens[i].is("beforeEach");
            after_each |= tokens[i].is("afterEach");
            if let Some(call_close) = pairs[i + 1]
                && let Some(function) = parse_function(&tokens, &pairs, i + 2)
                && (function.tokens.end == call_close
                    || (tok_is(&tokens, function.tokens.end, ",")
                        && function.tokens.end + 1 == call_close))
            {
                inert.push(function.tokens);
            }
        }
        // Only top-level calls register hooks, so step over every other bracketed group. The
        // arguments of a recognized `request` call are covered by `inert`.
        i = pairs[i].map_or(i, |close| close.max(i)) + 1;
    }

    let dynamic = (0..tokens.len())
        .filter(|&i| is_dynamic_registration(&tokens, i))
        .find(|i| !inert.iter().any(|range| range.contains(i)))
        .map(|i| tokens[i].start);
    Ok(Scan {
        requests,
        dynamic,
        before_each,
        after_each,
        len: source.len(),
    })
}

/// Whether top-level token `i` is at the start of a standalone statement (not inside braceless
/// control flow such as `if (x) request(...)`, `for (...) request(...)`, `else request(...)`,
/// an arrow body `() => request(...)`, or a logical/conditional expression).
fn is_statement_start(
    source: &str,
    tokens: &[Tok<'_>],
    open_for_close: &[Option<usize>],
    i: usize,
) -> bool {
    if i == 0 {
        return true;
    }
    let prev = &tokens[i - 1];
    if prev.is(";") || prev.is("}") {
        return true;
    }
    if !source[prev.end()..tokens[i].start].contains('\n') {
        return false;
    }
    if prev.is(")") {
        let Some(open) = open_for_close[i - 1] else {
            return false;
        };
        let is_control = open > 0
            && ["if", "for", "while", "with"]
                .iter()
                .any(|kw| tokens[open - 1].is(kw));
        return !is_control;
    }
    matches!(prev.kind, TokenKind::Number | TokenKind::String)
        || prev.is("]")
        || (prev.is_ident()
            && !matches!(
                prev.text,
                "else"
                    | "do"
                    | "return"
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
                    | "instanceof"
                    | "export"
                    | "default"
            ))
}

/// Whether the token at `i` could register a request without a literal top-level call.
fn is_dynamic_registration(tokens: &[Tok<'_>], i: usize) -> bool {
    let tok = &tokens[i];
    if tok.kind == TokenKind::String {
        // A top-level template literal `${...}` executes its expressions at load time.
        return tok.text.starts_with('`')
            && tok.text.contains("${")
            && ["request", "eval", "Function", "globalThis", "this", "\\"]
                .iter()
                .any(|needle| tok.text.contains(needle));
    }
    let after_dot = i > 0 && tokens[i - 1].is(".");
    if tok.is("request") {
        return !after_dot || (i > 1 && tokens[i - 2].is("this"));
    }
    // `\` outside a literal starts an escaped identifier, which could spell `request`.
    tok.is("\\")
        || (!after_dot
            && ["eval", "Function", "globalThis", "this"]
                .iter()
                .any(|n| tok.is(n)))
}

/// Whether the identifier at `i` is only the ASCII tail of a longer name such as `érequest`.
fn touches_non_ascii(tokens: &[Tok<'_>], i: usize) -> bool {
    i > 0 && tokens[i - 1].end() == tokens[i].start && !tokens[i - 1].text.is_ascii()
}

/// Read the `request("<id>", ...)` call whose name is at token `i`. Returns `None` when the id
/// isn't a plain string.
fn parse_registration(
    tokens: &[Tok<'_>],
    pairs: &[Option<usize>],
    i: usize,
    inert: &mut Vec<Range<usize>>,
) -> Option<RequestHooks> {
    let call_close = pairs[i + 1]?;
    let id_tok = tokens
        .get(i + 2)
        .filter(|tok| tok.kind == TokenKind::String && !tok.text.contains('\\'))?;
    let id = decode_simple_js_string(id_tok.text).filter(|id| !id.trim().is_empty())?;
    if !tok_is(tokens, i + 3, ",") && i + 3 != call_close {
        return None;
    }
    let mut request = RequestHooks {
        id,
        id_range: id_tok.start + 1..id_tok.end() - 1,
        before: SlotState::Missing,
        after: SlotState::Missing,
        insert_at: tokens[i].start,
        needs_comma: false,
        call_at: tokens[i].start,
        last_entry: None,
        blocked: None,
    };

    let open = i + 4;
    let object_close = tok_is(tokens, open, "{").then(|| pairs[open]).flatten();
    let Some(object_close) = object_close.filter(|&close| {
        close + 1 == call_close || (tok_is(tokens, close + 1, ",") && close + 2 == call_close)
    }) else {
        request.blocked = Some(Blocked::new(
            NotEditableReason::UnrecognizedRegistration,
            tokens[i].start,
        ));
        return Some(request);
    };

    let last = &tokens[object_close - 1];
    request.insert_at = last.end();
    request.needs_comma = object_close - 1 > open && !last.is(",");
    for entry in object_entries(tokens, open) {
        request.last_entry = Some(tokens[entry.start].start);
        let Some(key) = entry.key(tokens) else {
            // A spread, computed key, or accessor could define or override any hook.
            request.blocked = Some(Blocked::new(
                NotEditableReason::UnrecognizedRegistration,
                tokens[entry.start].start,
            ));
            continue;
        };
        let next = key.index + 1;
        let function = if tok_is(tokens, next, ":") {
            parse_function(tokens, pairs, next + 1)
        } else if tok_is(tokens, next, "(") {
            parse_parameters_and_body(tokens, pairs, next, false)
        } else if next == entry.end {
            None
        } else {
            request.blocked = Some(Blocked::new(
                NotEditableReason::UnrecognizedRegistration,
                tokens[entry.start].start,
            ));
            continue;
        }
        // Reject anything after the function, such as `.bind(x)`.
        .filter(|function| function.tokens.end == entry.end);

        if let Some(function) = &function {
            inert.push(function.tokens.clone());
        }
        let Some(slot) = HookSlot::ALL
            .into_iter()
            .find(|slot| slot.key() == key.name)
        else {
            if key.name != "onError" {
                // Unknown keys (notably `__proto__`, which inherits hooks at runtime) make the
                // registration unsafe to edit from a card.
                request.blocked = Some(Blocked::new(
                    NotEditableReason::UnrecognizedRegistration,
                    tokens[entry.start].start,
                ));
            }
            continue;
        };
        let at = tokens[entry.start].start;
        let state = if *request.slot(slot) != SlotState::Missing {
            SlotState::Blocked(Blocked::new(NotEditableReason::DuplicateHook, at))
        } else if key.async_method || is_async_value(tokens, &entry, next) {
            SlotState::Blocked(Blocked::new(NotEditableReason::Async, at))
        } else if let Some(function) = function {
            SlotState::Found {
                body: function.body,
                params: function.params,
            }
        } else {
            SlotState::Blocked(Blocked::new(NotEditableReason::NotInline, at))
        };
        *request.slot_mut(slot) = state;
    }
    Some(request)
}

/// Whether an entry's value, after the `:` at `colon`, starts with `async`.
fn is_async_value(tokens: &[Tok<'_>], entry: &ObjectEntry, colon: usize) -> bool {
    tok_is(tokens, colon, ":")
        && tok_is(tokens, colon + 1, "async")
        // `after: async` alone refers to a variable of that name.
        && colon + 2 < entry.end
}

struct Function {
    params: Vec<String>,
    /// Byte range between the body's braces.
    body: Range<usize>,
    /// Token range from the parameters to the closing brace.
    tokens: Range<usize>,
}

/// Read a function or arrow function with a braced body, starting at token `i`.
fn parse_function(tokens: &[Tok<'_>], pairs: &[Option<usize>], i: usize) -> Option<Function> {
    if tok_is(tokens, i, "function") {
        let named = tokens.get(i + 1).is_some_and(Tok::is_ident);
        return parse_parameters_and_body(tokens, pairs, i + 1 + usize::from(named), false);
    }
    parse_parameters_and_body(tokens, pairs, i, true)
}

fn parse_parameters_and_body(
    tokens: &[Tok<'_>],
    pairs: &[Option<usize>],
    i: usize,
    arrow: bool,
) -> Option<Function> {
    let first = tokens.get(i)?;
    let (params, mut open) = if first.is("(") {
        let close = pairs[i]?;
        (parameter_names(&tokens[i + 1..close]), close + 1)
    } else if arrow && first.is_ident() {
        (vec![first.text.to_owned()], i + 1)
    } else {
        return None;
    };
    if arrow {
        if !tok_is(tokens, open, "=") || !tok_is(tokens, open + 1, ">") {
            return None;
        }
        open += 2;
    }
    if !tok_is(tokens, open, "{") {
        return None;
    }
    let close = pairs[open]?;
    Some(Function {
        params,
        body: tokens[open].end()..tokens[close].start,
        tokens: i..close + 1,
    })
}

/// Positional parameter names: plain `name` or `name = default` keeps its identifier, while
/// destructured or rest parameters become `""` so later parameters keep their argument index.
fn parameter_names(tokens: &[Tok<'_>]) -> Vec<String> {
    let mut names = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut push_param = |slice: &[Tok<'_>]| {
        if slice.is_empty() {
            return;
        }
        let name = slice
            .first()
            .filter(|tok| tok.is_ident() && slice.get(1).is_none_or(|next| next.is("=")))
            .map_or("", |tok| tok.text);
        names.push(name.to_owned());
    };
    for (i, tok) in tokens.iter().enumerate() {
        if tok.is("{") || tok.is("(") || tok.is("[") {
            depth += 1;
        } else if tok.is("}") || tok.is(")") || tok.is("]") {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && tok.is(",") {
            push_param(&tokens[start..i]);
            start = i + 1;
        }
    }
    push_param(&tokens[start..]);
    names
}

type BracketPairs = (Vec<Option<usize>>, Vec<Option<usize>>);

/// Pair every opening bracket with its closing one, by token index, and return the inverse
/// map (`open_for_close`). Fails with the byte offset of the first unmatched bracket.
fn match_brackets(tokens: &[Tok<'_>]) -> std::result::Result<BracketPairs, usize> {
    let mut pairs = vec![None; tokens.len()];
    let mut open_for_close = vec![None; tokens.len()];
    let mut open: Vec<usize> = Vec::new();
    for (i, tok) in tokens.iter().enumerate() {
        if tok.kind == TokenKind::String {
            continue;
        }
        let expected = match tok.text {
            "{" | "(" | "[" => {
                open.push(i);
                continue;
            }
            "}" => "{",
            ")" => "(",
            "]" => "[",
            _ => continue,
        };
        match open.pop() {
            Some(start) if tokens[start].text == expected => {
                pairs[start] = Some(i);
                open_for_close[i] = Some(start);
            }
            _ => return Err(tok.start),
        }
    }
    match open.first() {
        Some(&unclosed) => Err(tokens[unclosed].start),
        None => Ok((pairs, open_for_close)),
    }
}

/// Whether `tok` unambiguously forces a following `/` to be division rather than a regex literal.
fn forces_division(tok: &Tok<'_>) -> bool {
    matches!(tok.kind, TokenKind::Number | TokenKind::String)
        || tok.is("]")
        || (tok.is_ident()
            && !crate::highlight::expression_follows_word(tok.text)
            && !matches!(
                tok.text,
                "break" | "continue" | "debugger" | "instanceof" | "export" | "default"
            ))
}

/// Find a `/` that our lexer may have read wrongly as a regex or as division, where the other
/// reading would change which quotes, brackets, or calls count as code.
fn ambiguous_slash(source: &str, tokens: &[Tok<'_>]) -> Option<usize> {
    (0..tokens.len())
        .find(|&i| {
            let tok = &tokens[i];
            let previous = i.checked_sub(1).map(|p| &tokens[p]);
            if tok.is("/") {
                if previous.is_some_and(forces_division) {
                    return false;
                }
                let literal =
                    possible_js_regex_end(source, tok.start).map(|end| &source[tok.start..end]);
                literal.is_some_and(|text| !crate::highlight::is_neutral_template_slash(text))
            } else if tok.kind == TokenKind::String && tok.text.starts_with('/') {
                let Some(previous) = previous else {
                    return false;
                };
                let after_postfix = i > 1
                    && ((previous.is("+") && tokens[i - 2].is("+"))
                        || (previous.is("-") && tokens[i - 2].is("-")));
                let after_name = previous.is_ident()
                    && (["of", "await", "yield"].iter().any(|w| previous.is(w))
                        || (i > 1 && tokens[i - 2].is(".")));
                if !(after_postfix || after_name) {
                    return false;
                }
                // If this regex was actually division, identifiers or `(` inside it would be code
                // (e.g. `i++ / request(id, {}) / 2`), hiding dynamic registrations.
                let body = tok
                    .text
                    .rfind('/')
                    .filter(|&end| end > 0)
                    .map_or("", |end| &tok.text[1..end]);
                !crate::highlight::is_neutral_template_slash(tok.text)
                    || body
                        .bytes()
                        .any(|b| is_js_ident_start(b) || b == b'(' || !b.is_ascii())
            } else {
                false
            }
        })
        .map(|i| tokens[i].start)
}
