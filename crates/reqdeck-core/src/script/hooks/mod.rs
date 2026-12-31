//! Locates the `before` and `after` hooks of each `request("<id>", { ... })` in a
//! `<file>.http.js` sidecar, so Cards view can edit one hook without touching the rest.
//!
//! This is a strict allowlist, not a JavaScript parser: any shape that is not fully
//! recognized is reported as [`HookLookup::NotEditable`], and the caller must not write to it.

mod scan;
mod text;

pub use text::{HookPosition, HookText};

#[cfg(feature = "scripting")]
use self::scan::syntax_error_at;
use self::{scan::scan, text::opening_line};
use super::discover::MAX_SCRIPT_BYTES;
use crate::editor::EditorBuffer;
use anyhow::{Result, bail};
use std::ops::Range;

/// A hook that Cards view can edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HookSlot {
    Before,
    After,
}

impl HookSlot {
    pub const ALL: [Self; 2] = [Self::Before, Self::After];

    /// Key of this hook in `request("<id>", { ... })`.
    pub fn key(self) -> &'static str {
        match self {
            Self::Before => "before",
            Self::After => "after",
        }
    }

    /// Parameters given to a new hook. Snippets use these names.
    pub fn default_params(self) -> &'static [&'static str] {
        match self {
            Self::Before => &["req", "ctx"],
            Self::After => &["res", "req", "ctx"],
        }
    }
}

/// Why a hook can only be edited in the script file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotEditableReason {
    /// The script has a syntax error or unbalanced brackets.
    InvalidScript,
    /// The script contains code whose brackets can't be matched reliably.
    AmbiguousScript,
    /// The same id is registered more than once.
    DuplicateRequest,
    /// `before` or `after` appears more than once in the same registration.
    DuplicateHook,
    /// The registration is not a plain `request("<id>", { ... })`.
    UnrecognizedRegistration,
    /// The hook is not a function with a `{ ... }` body written in place.
    NotInline,
    Async,
    /// `request` is also called or passed around in a way that can't be read statically, so
    /// adding a hook could register the same id twice.
    DynamicRegistration,
}

impl NotEditableReason {
    pub fn message(self) -> &'static str {
        match self {
            Self::InvalidScript => "The script has a syntax error",
            Self::AmbiguousScript => "The script has code the card can't read reliably",
            Self::DuplicateRequest => "This request is registered more than once",
            Self::DuplicateHook => "This hook is defined more than once",
            Self::UnrecognizedRegistration => "This request's hooks aren't written out in place",
            Self::NotInline => "This hook isn't written out in place",
            Self::Async => "Async hooks aren't supported",
            Self::DynamicRegistration => "The script registers requests from code",
        }
    }
}

/// Where a missing hook can be added, as a byte offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertPoint {
    /// Inside the existing `request("<id>", { ... })`, right after its last entry.
    InRequest {
        at: usize,
        /// A `,` must be written before the new hook.
        needs_comma: bool,
    },
    /// At the end of the script, as a new `request("<id>", { ... })`. The script may not end
    /// with a line break.
    NewRequest { at: usize },
}

/// Result of [`HookMap::lookup`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookLookup {
    Found {
        /// Byte range between the braces of the hook's function.
        body: Range<usize>,
        /// Positional parameter names: plain names keep their identifier, while destructured
        /// or rest parameters are `""` so later parameters keep their argument index.
        params: Vec<String>,
    },
    Missing {
        insert: InsertPoint,
    },
    NotEditable {
        reason: NotEditableReason,
        /// Byte offset of the code responsible.
        at: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Blocked {
    pub(super) reason: NotEditableReason,
    pub(super) at: usize,
}

impl Blocked {
    pub(super) fn new(reason: NotEditableReason, at: usize) -> Self {
        Self { reason, at }
    }
}

impl From<Blocked> for HookLookup {
    fn from(blocked: Blocked) -> Self {
        Self::NotEditable {
            reason: blocked.reason,
            at: blocked.at,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum SlotState {
    #[default]
    Missing,
    Found {
        body: Range<usize>,
        params: Vec<String>,
    },
    Blocked(Blocked),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RequestHooks {
    pub(super) id: String,
    /// The id between its quotes.
    pub(super) id_range: Range<usize>,
    pub(super) before: SlotState,
    pub(super) after: SlotState,
    pub(super) insert_at: usize,
    pub(super) needs_comma: bool,
    /// Start of the `request` call.
    pub(super) call_at: usize,
    /// Start of the last entry in the object.
    pub(super) last_entry: Option<usize>,
    /// Applies to the whole registration, whatever the state of each slot.
    pub(super) blocked: Option<Blocked>,
}

impl RequestHooks {
    fn slot(&self, slot: HookSlot) -> &SlotState {
        match slot {
            HookSlot::Before => &self.before,
            HookSlot::After => &self.after,
        }
    }

    fn slot_mut(&mut self, slot: HookSlot) -> &mut SlotState {
        match slot {
            HookSlot::Before => &mut self.before,
            HookSlot::After => &mut self.after,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Scan {
    pub(super) requests: Vec<RequestHooks>,
    /// First use of `request` that can't be read statically.
    pub(super) dynamic: Option<usize>,
    /// The script calls `beforeEach` at its top level.
    pub(super) before_each: bool,
    /// The script calls `afterEach` at its top level.
    pub(super) after_each: bool,
    /// Length of the scanned text.
    pub(super) len: usize,
}

/// Position of every request hook in one script.
///
/// Built once from a buffer, then kept in step with the card's own edits by
/// [`HookMap::set_body`]. It is deliberately not rebuilt while the user types: half-typed code
/// is often unbalanced, and a new scan could pick the wrong closing brace.
#[derive(Clone, Debug)]
pub struct HookMap {
    revision: u64,
    scan: std::result::Result<Scan, Blocked>,
}

impl HookMap {
    /// Locate the hooks in `buffer`. With the `scripting` feature, a script that QuickJS can't
    /// compile is not editable at all. Nothing in the script is executed.
    pub fn new(buffer: &EditorBuffer) -> Self {
        let source = buffer.text();
        let scan = if source.len() as u64 > MAX_SCRIPT_BYTES {
            Err(Blocked::new(NotEditableReason::InvalidScript, 0))
        } else {
            scan(source)
        };
        #[cfg(feature = "scripting")]
        let scan = scan.and_then(|scan| match syntax_error_at(source) {
            Some(at) => Err(Blocked::new(NotEditableReason::InvalidScript, at)),
            None => Ok(scan),
        });
        Self {
            revision: buffer.revision(),
            scan,
        }
    }

    /// Whether the map still describes `buffer`. When it doesn't, the text was changed by
    /// something other than this map, and a new map is needed.
    pub fn is_current(&self, buffer: &EditorBuffer) -> bool {
        self.revision == buffer.revision()
    }

    /// Whether `old` can be renamed to `new` without a request losing its hooks. The error says
    /// why not. Renaming an id the script doesn't use is fine.
    pub fn check_rename(&self, old: &str, new: &str) -> std::result::Result<(), &'static str> {
        let scan = match &self.scan {
            Ok(scan) => scan,
            Err(blocked) => return Err(blocked.reason.message()),
        };
        if scan.dynamic.is_some() {
            return Err(NotEditableReason::DynamicRegistration.message());
        }
        let Some(request) = scan.requests.iter().find(|request| request.id == old) else {
            return Ok(());
        };
        if (request.blocked).is_some_and(|b| b.reason == NotEditableReason::DuplicateRequest) {
            return Err(NotEditableReason::DuplicateRequest.message());
        }
        if self.has_request(new) {
            return Err("The script already has hooks for this name");
        }
        Ok(())
    }

    /// Change the id in `request("<old>", ...)`, and move every tracked position to match. Other
    /// hooks may hold half-typed code. Returns whether the script uses `old` at all.
    ///
    /// Fails without changing anything if the map is out of date or [`Self::check_rename`] fails.
    pub fn rename_request(
        &mut self,
        buffer: &mut EditorBuffer,
        old: &str,
        new: &str,
    ) -> Result<bool> {
        if !self.is_current(buffer) {
            bail!("The script changed; its hooks must be located again before editing");
        }
        // Valid ids need no escaping, whichever quotes the script uses.
        if !crate::response_ref::is_valid_request_id(new) {
            bail!("Invalid request name: {new}");
        }
        self.check_rename(old, new).map_err(anyhow::Error::msg)?;
        let Ok(scan) = &mut self.scan else {
            return Ok(false);
        };
        let Some(index) = scan.requests.iter().position(|request| request.id == old) else {
            return Ok(false);
        };
        let range = scan.requests[index].id_range.clone();
        buffer.replace_byte_range(range.clone(), new);
        scan.apply_edit(&range, new.len());
        scan.requests[index].id = new.to_owned();
        self.revision = buffer.revision();
        Ok(true)
    }

    /// Whether the script has its own `request("<id>", ...)` for `id`.
    pub fn has_request(&self, id: &str) -> bool {
        self.scan
            .as_ref()
            .is_ok_and(|scan| scan.requests.iter().any(|request| request.id == id))
    }

    /// Whether a whole-file hook runs next to `slot`: `beforeEach` before it, or `afterEach`
    /// after it.
    pub fn has_file_hook(&self, slot: HookSlot) -> bool {
        self.scan.as_ref().is_ok_and(|scan| match slot {
            HookSlot::Before => scan.before_each,
            HookSlot::After => scan.after_each,
        })
    }

    pub fn lookup(&self, id: &str, slot: HookSlot) -> HookLookup {
        let scan = match &self.scan {
            Ok(scan) => scan,
            Err(blocked) => return (*blocked).into(),
        };
        let Some(request) = scan.requests.iter().find(|request| request.id == id) else {
            return match scan.dynamic {
                Some(at) => Blocked::new(NotEditableReason::DynamicRegistration, at).into(),
                None => HookLookup::Missing {
                    insert: InsertPoint::NewRequest { at: scan.len },
                },
            };
        };
        if let Some(blocked) = request.blocked {
            return blocked.into();
        }
        match request.slot(slot) {
            SlotState::Missing => HookLookup::Missing {
                insert: InsertPoint::InRequest {
                    at: request.insert_at,
                    needs_comma: request.needs_comma,
                },
            },
            SlotState::Found { body, params } => HookLookup::Found {
                body: body.clone(),
                params: params.clone(),
            },
            SlotState::Blocked(blocked) => (*blocked).into(),
        }
    }

    /// Replace the text between the braces of an existing hook in `buffer`, and move every
    /// tracked position to match. `new_body` may be half-typed code. Returns whether the
    /// buffer changed.
    ///
    /// Fails without changing anything if the map is out of date or the hook isn't editable.
    pub fn set_body(
        &mut self,
        buffer: &mut EditorBuffer,
        id: &str,
        slot: HookSlot,
        new_body: &str,
    ) -> Result<bool> {
        if !self.is_current(buffer) {
            bail!("The script changed; its hooks must be located again before editing");
        }
        let HookLookup::Found { body, .. } = self.lookup(id, slot) else {
            bail!("`{}` for `{id}` can't be edited here", slot.key());
        };
        if !buffer.replace_byte_range(body.clone(), new_body) {
            return Ok(false);
        }
        if let Ok(scan) = &mut self.scan {
            scan.apply_edit(&body, new_body.len());
        }
        self.revision = buffer.revision();
        Ok(true)
    }

    /// Add an empty hook to `buffer`, along with its `request("<id>", { ... })` if there is none
    /// yet, and move every tracked position to match. Other hooks may hold half-typed code.
    ///
    /// Fails without changing anything if the map is out of date or the hook can't be added.
    pub fn insert_hook(
        &mut self,
        buffer: &mut EditorBuffer,
        id: &str,
        slot: HookSlot,
    ) -> Result<()> {
        if !self.is_current(buffer) {
            bail!("The script changed; its hooks must be located again before editing");
        }
        if !crate::response_ref::is_valid_request_id(id) {
            bail!("Invalid request name: {id}");
        }
        let HookLookup::Missing { insert } = self.lookup(id, slot) else {
            bail!("`{}` for `{id}` can't be added here", slot.key());
        };
        let Ok(scan) = &mut self.scan else {
            unreachable!("a script that can't be scanned has no missing hooks");
        };
        let source = buffer.text();
        let unit = indent_unit(source);
        let params = slot.default_params();
        let function = format!("{}({}) {{}}", slot.key(), params.join(", "));
        let index = scan.requests.iter().position(|request| request.id == id);

        // The text around the function, and the range they replace.
        let (range, before, after) = match (insert, index) {
            (InsertPoint::InRequest { at, needs_comma }, Some(index)) => {
                let request = &scan.requests[index];
                let call_indent = leading_whitespace(opening_line(source, request.call_at));
                let indent = request
                    .last_entry
                    .map(|entry| opening_line(source, entry))
                    .filter(|line| line.trim().is_empty())
                    .map_or_else(|| format!("{call_indent}{unit}"), str::to_owned);
                let comma = if needs_comma { "," } else { "" };
                let rest_of_line = source[at..].split('\n').next().unwrap_or("");
                if rest_of_line.trim_start().starts_with("//") {
                    // Keep the comment next to the entry it follows.
                    let before = format!("{comma}{rest_of_line}\n{indent}");
                    (at..at + rest_of_line.len(), before, ",".to_owned())
                } else if rest_of_line.trim().is_empty() {
                    (at..at, format!("{comma}\n{indent}"), ",".to_owned())
                } else {
                    // The closing brace is on this line, so move it to its own.
                    let spaces = leading_whitespace(rest_of_line).len();
                    let after = format!(",\n{call_indent}");
                    (at..at + spaces, format!("{comma}\n{indent}"), after)
                }
            }
            _ => {
                let gap = if source.is_empty() || source.ends_with("\n\n") {
                    ""
                } else if source.ends_with('\n') {
                    "\n"
                } else {
                    "\n\n"
                };
                let id = serde_json::to_string(id)?;
                let before = format!("{gap}request({id}, {{\n{unit}");
                (source.len()..source.len(), before, ",\n});\n".to_owned())
            }
        };
        let gap = before.len() - before.trim_start_matches('\n').len();
        let entry = range.start + before.len();
        let body = entry + function.len() - 1;
        let text = format!("{before}{function}{after}");
        buffer.replace_byte_range(range.clone(), &text);

        scan.apply_edit(&range, text.len());
        let id_start = range.start + gap + "request(\"".len();
        let index = index.unwrap_or_else(|| {
            scan.requests.push(RequestHooks {
                id: id.to_owned(),
                id_range: id_start..id_start + id.len(),
                before: SlotState::Missing,
                after: SlotState::Missing,
                insert_at: 0,
                needs_comma: false,
                call_at: range.start + gap,
                last_entry: None,
                blocked: None,
            });
            scan.requests.len() - 1
        });
        let request = &mut scan.requests[index];
        request.insert_at = entry + function.len() + 1;
        request.needs_comma = false;
        request.last_entry = Some(entry);
        *request.slot_mut(slot) = SlotState::Found {
            body: body..body,
            params: params.iter().map(|&name| name.to_owned()).collect(),
        };
        scan.len = buffer.text().len();
        self.revision = buffer.revision();
        Ok(())
    }
}

/// One level of indent in the style of `source`.
fn indent_unit(source: &str) -> &'static str {
    let first = source
        .lines()
        .map(leading_whitespace)
        .find(|indent| !indent.is_empty());
    match first {
        Some(indent) if indent.starts_with('\t') => "\t",
        Some("    ") => "    ",
        _ => "  ",
    }
}

pub(super) fn leading_whitespace(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

impl Scan {
    /// Move every tracked position after `edited`, a hook body or text outside all hooks, was
    /// replaced by `new_len` bytes.
    fn apply_edit(&mut self, edited: &Range<usize>, new_len: usize) {
        let shift = |offset: &mut usize| *offset = shift_offset(*offset, edited, new_len);
        for request in &mut self.requests {
            shift(&mut request.insert_at);
            shift(&mut request.call_at);
            request.id_range = shift_body(request.id_range.clone(), edited, new_len);
            if let Some(at) = &mut request.last_entry {
                shift(at);
            }
            if let Some(blocked) = &mut request.blocked {
                shift(&mut blocked.at);
            }
            for slot in HookSlot::ALL {
                match request.slot_mut(slot) {
                    SlotState::Missing => {}
                    SlotState::Blocked(blocked) => shift(&mut blocked.at),
                    SlotState::Found { body, .. } => {
                        *body = shift_body(body.clone(), edited, new_len);
                    }
                }
            }
        }
        if let Some(at) = &mut self.dynamic {
            shift(at);
        }
        shift(&mut self.len);
    }
}

/// Move `offset` after `edited` was replaced by `new_len` bytes. Offsets inside the replaced
/// text move to its start.
fn shift_offset(offset: usize, edited: &Range<usize>, new_len: usize) -> usize {
    if offset <= edited.start {
        offset
    } else if offset >= edited.end {
        offset - edited.end + edited.start + new_len
    } else {
        edited.start
    }
}

/// Move a hook body after `edited`, itself a hook body, was replaced by `new_len` bytes. Hook
/// bodies never overlap or touch, because each one is enclosed in its own braces.
fn shift_body(body: Range<usize>, edited: &Range<usize>, new_len: usize) -> Range<usize> {
    if body == *edited {
        body.start..body.start + new_len
    } else {
        shift_offset(body.start, edited, new_len)..shift_offset(body.end, edited, new_len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(source: &str) -> EditorBuffer {
        EditorBuffer::from_str_for_test("api.http.js", source)
    }

    fn lookup(source: &str, id: &str, slot: HookSlot) -> HookLookup {
        HookMap::new(&buffer(source)).lookup(id, slot)
    }

    /// Body text and parameters of an editable hook.
    #[track_caller]
    fn found<'a>(source: &'a str, id: &str, slot: HookSlot) -> (&'a str, Vec<String>) {
        match lookup(source, id, slot) {
            HookLookup::Found { body, params } => (&source[body], params),
            other => panic!("expected an editable hook in {source:?}, got {other:?}"),
        }
    }

    /// Reason and the source text it points at.
    #[track_caller]
    fn blocked<'a>(source: &'a str, id: &str, slot: HookSlot) -> (NotEditableReason, &'a str) {
        match lookup(source, id, slot) {
            HookLookup::NotEditable { reason, at } => (reason, &source[at..]),
            other => panic!("expected a read-only hook in {source:?}, got {other:?}"),
        }
    }

    #[test]
    fn finds_every_inline_function_form() {
        for (hook, params) in [
            ("after(res) { check(res); }", &["res"][..]),
            ("after: (res, req) => { check(res); }", &["res", "req"]),
            ("after: res => { check(res); }", &["res"]),
            ("after: function (res) { check(res); }", &["res"]),
            ("after: function named(res) { check(res); }", &["res"]),
            ("'after'() { check(res); }", &[]),
            (
                "after({ status }, req = {}, ...rest) { check(res); }",
                &["", "req", ""],
            ),
        ] {
            for tail in ["", ","] {
                let source =
                    format!("request(\"a\", {{ before() {{}}, {hook}{tail} onError() {{}} }});");
                // Without a comma between entries the script is invalid.
                if tail.is_empty() {
                    assert!(matches!(
                        lookup(&source, "a", HookSlot::After),
                        HookLookup::NotEditable { .. }
                    ));
                    continue;
                }
                let (body, names) = found(&source, "a", HookSlot::After);
                assert_eq!(body, " check(res); ");
                assert_eq!(names, params);
                assert_eq!(found(&source, "a", HookSlot::Before).0, "");
            }
        }
    }

    #[test]
    fn reads_hooks_past_brackets_in_literals_and_comments() {
        let source = r#"
// request("a", { after() {
/* } */
request('a', {
  before(req) {
    const s = "}" + '{' + `} ${`{ ${req.url}`} }`;
    if (/[{"]/.test(s)) { /* } */ }
    // }
  },
  after(res) { ok(res.elapsedMs / 2 / 1); },
},);
"#;
        let (body, _) = found(source, "a", HookSlot::Before);
        assert!(body.starts_with("\n    const s") && body.ends_with("// }\n  "));
        assert_eq!(
            found(source, "a", HookSlot::After).0,
            " ok(res.elapsedMs / 2 / 1); "
        );
    }

    #[test]
    fn reads_the_scaffold_and_example_scripts() {
        // Git may check this file out with CRLF. The editor always works on LF text.
        let source = include_str!("../../../../../examples/workspace/users.http.js");
        let source = &source.replace("\r\n", "\n");
        assert!(
            found(source, "create_user", HookSlot::Before)
                .0
                .contains("last_user_id")
        );
        assert!(
            found(source, "get_user", HookSlot::After)
                .0
                .contains("returns user record")
        );
        assert!(matches!(
            lookup(source, "get_user", HookSlot::Before),
            HookLookup::Missing {
                insert: InsertPoint::InRequest {
                    needs_comma: false,
                    ..
                }
            }
        ));
    }

    #[test]
    fn hooks_not_written_in_place_are_read_only() {
        use NotEditableReason::*;
        for (hooks, reason) in [
            ("{ after: checkToken }", NotInline),
            ("{ after }", NotInline),
            ("{ after: (res) => check(res) }", NotInline),
            ("{ after: function* (res) {} }", NotInline),
            ("{ after: function (res) {}.bind(null) }", NotInline),
            ("{ after: wrap((res) => {}) }", NotInline),
            ("{ async after(res) {} }", Async),
            ("{ after: async (res) => {} }", Async),
            ("{ after: async function (res) {} }", Async),
            ("{ after() {}, after() {} }", DuplicateHook),
            ("{ after() {}, 'after': check }", DuplicateHook),
            ("{ after() {}, ...shared }", UnrecognizedRegistration),
            ("{ after() {}, ['after']: x }", UnrecognizedRegistration),
            ("{ get after() { return x; } }", UnrecognizedRegistration),
            ("{ *after() {} }", UnrecognizedRegistration),
            ("shared", UnrecognizedRegistration),
            ("{ after() {} }.shared", UnrecognizedRegistration),
            ("make({ after() {} })", UnrecognizedRegistration),
        ] {
            let source = format!("request(\"a\", {hooks});\nrequest(\"b\", {{ after() {{}} }});");
            assert_eq!(blocked(&source, "a", HookSlot::After).0, reason, "{source}");
            // Other requests in the file are unaffected.
            assert_eq!(found(&source, "b", HookSlot::After).0, "", "{source}");
        }

        let source = "request('a', { after() {} });\nrequest(\"a\", { before() {} });";
        let (reason, at) = blocked(source, "a", HookSlot::Before);
        assert_eq!(reason, DuplicateRequest);
        assert!(at.starts_with("request(\"a\""));
    }

    #[test]
    fn unreadable_scripts_are_read_only_as_a_whole() {
        use NotEditableReason::*;
        let hook = "request(\"a\", { after() {} });";
        for (code, reason) in [
            ("if (x) {", InvalidScript),
            ("foo(];", InvalidScript),
            ("}", InvalidScript),
            ("const s = \"open;", InvalidScript),
            ("const s = `open ${x;", InvalidScript),
            ("/* open", InvalidScript),
            ("/* closed *//* open", InvalidScript),
            ("if (x) /\"/.test(x);", AmbiguousScript),
            ("if (x) /[{]/.test(x);", AmbiguousScript),
            ("{}\n/[//]/.test(x);", AmbiguousScript),
            ("i++ / '/' / 2;", AmbiguousScript),
            ("// a\rfoo();", AmbiguousScript),
            ("// a\u{2028}foo();", AmbiguousScript),
        ] {
            let source = format!("{hook}\n{code}\n");
            assert_eq!(
                blocked(&source, "a", HookSlot::After).0,
                reason,
                "{source:?}"
            );
            assert!(matches!(
                lookup(&source, "new", HookSlot::After),
                HookLookup::NotEditable { .. }
            ));
        }
        // Comments that touch are read one by one.
        let source = format!("{hook}\n/* {{ */// }}\n/**//* }} */\n");
        found(&source, "a", HookSlot::After);
        // Ordinary division is not ambiguous.
        let source = format!("{hook}\nconst x = (a + b) / (c) / 2, y = i++ / 2 / 3;\n");
        found(&source, "a", HookSlot::After);
    }

    #[test]
    fn missing_hooks_report_where_to_insert() {
        for (source, before_insert, needs_comma) in [
            ("request(\"a\", {});", "request(\"a\", {", false),
            (
                "request(\"a\", { before() {} });",
                "request(\"a\", { before() {}",
                true,
            ),
            (
                "request(\"a\", { before() {}, // note\n});",
                "request(\"a\", { before() {},",
                false,
            ),
        ] {
            assert_eq!(
                lookup(source, "a", HookSlot::After),
                HookLookup::Missing {
                    insert: InsertPoint::InRequest {
                        at: before_insert.len(),
                        needs_comma,
                    }
                }
            );
        }
        for source in ["", "// @timeout 1500\n", "request(\"b\", {});"] {
            assert_eq!(
                lookup(source, "a", HookSlot::After),
                HookLookup::Missing {
                    insert: InsertPoint::NewRequest { at: source.len() }
                }
            );
        }
    }

    #[test]
    fn registrations_made_from_code_block_only_new_requests() {
        for code in [
            "for (const id of ids) { request(id, hooks); }",
            "function add() { request(\"x\", {}); }",
            "request(prefix + \"x\", {});",
            "request(\"\\x61\", {});",
            "request(`${x}`, {});",
            "const register = request;",
            "this.request(\"x\", {});",
            "globalThis[name](\"x\", {});",
            "eval(code);",
            "r\\u0065quest(\"x\", {});",
        ] {
            let source = format!("{code}\nrequest(\"a\", {{ after() {{}} }});");
            let map = HookMap {
                revision: 0,
                scan: scan(&source),
            };
            assert!(
                matches!(
                    map.lookup("new", HookSlot::After),
                    HookLookup::NotEditable {
                        reason: NotEditableReason::DynamicRegistration,
                        at,
                    } if at < code.len()
                ),
                "{source}"
            );
            assert!(matches!(
                map.lookup("a", HookSlot::After),
                HookLookup::Found { .. }
            ));
            assert!(matches!(
                map.lookup("a", HookSlot::Before),
                HookLookup::Missing { .. }
            ));
        }
    }

    #[test]
    fn hook_code_named_request_does_not_block_new_requests() {
        let source = r#"
beforeEach((request) => { request.setHeader("a", "b"); });
request("a", {
  before(request) { request.setQuery("a", "b"); },
  after: (res, request) => { log(request.url, api.request); },
  onError(err, request) { log(request.url); },
});
"#;
        assert!(matches!(
            lookup(source, "new", HookSlot::After),
            HookLookup::Missing { .. }
        ));
    }

    #[cfg(feature = "scripting")]
    #[test]
    fn scripts_quickjs_cannot_compile_are_read_only() {
        let source = "request(\"a\", { after() {} });\nconst = 1;\n";
        let (reason, at) = blocked(source, "a", HookSlot::After);
        assert_eq!(reason, NotEditableReason::InvalidScript);
        assert_eq!(at, "const = 1;\n");
    }

    #[test]
    fn half_typed_hook_keeps_every_other_hook_editable() {
        let mut buf = buffer(
            "request(\"a\", { before() {}, after() { x(); } });\nrequest(\"b\", { after() { y(); } });\n",
        );
        let mut map = HookMap::new(&buf);
        assert!(
            map.set_body(&mut buf, "a", HookSlot::Before, " if (é) { ")
                .unwrap()
        );
        assert!(
            map.set_body(&mut buf, "b", HookSlot::After, " z(\"}")
                .unwrap()
        );
        assert!(map.set_body(&mut buf, "a", HookSlot::After, "").unwrap());
        assert!(!map.set_body(&mut buf, "a", HookSlot::After, "").unwrap());
        assert_eq!(
            buf.text(),
            "request(\"a\", { before() { if (é) { }, after() {} });\nrequest(\"b\", { after() { z(\"}} });\n"
        );
        // A map built from the same half-typed text can't be trusted with anything.
        assert!(matches!(
            HookMap::new(&buf).lookup("b", HookSlot::After),
            HookLookup::NotEditable { .. }
        ));
    }

    #[test]
    fn set_body_refuses_stale_maps_and_read_only_hooks() {
        let source = "request(\"a\", { after: check });\nrequest(\"b\", { after() {} });\n";
        let mut buf = buffer(source);
        let mut map = HookMap::new(&buf);
        assert!(map.set_body(&mut buf, "a", HookSlot::After, "x").is_err());
        assert!(map.set_body(&mut buf, "b", HookSlot::Before, "x").is_err());
        assert_eq!(buf.text(), source);

        buf.edit_text(|text| text.insert(0, '\n'));
        assert!(!map.is_current(&buf));
        assert!(map.set_body(&mut buf, "b", HookSlot::After, "x").is_err());
        assert_eq!(buf.text(), format!("\n{source}"));
    }

    #[test]
    fn file_hooks_and_registered_requests_are_reported() {
        let map = |source: &str| HookMap::new(&buffer(source));
        let both = map("beforeEach(setup);\nafterEach((res) => {});\nrequest(\"a\", {});");
        assert!(both.has_file_hook(HookSlot::Before) && both.has_file_hook(HookSlot::After));
        assert!(both.has_request("a") && !both.has_request("b"));
        let nested = map("function f() { beforeEach(() => {}); }\nx.afterEach(1);");
        assert!(!nested.has_file_hook(HookSlot::Before) && !nested.has_file_hook(HookSlot::After));
    }

    #[test]
    fn hook_text_keeps_real_line_numbers_and_strips_shared_indent() {
        let text = |source: &str| {
            let HookLookup::Found { body, .. } = lookup(source, "a", HookSlot::After) else {
                panic!("expected an editable hook in {source:?}");
            };
            let text = HookText::new(source, &body);
            let position = text.position(source, body.start);
            (
                position.header,
                position.first_line,
                text.content().to_owned(),
            )
        };
        let header = Some("after(res) {".to_owned());
        assert_eq!(
            text(
                "// é\nrequest(\"a\", {\n  after(res) {\n    if (x) {\n      y();\n    }\n\n    z();\n  },\n});"
            ),
            (header.clone(), 4, "if (x) {\n  y();\n}\n\nz();".to_owned())
        );
        // Re-indenting would change the template's text.
        assert_eq!(
            text("request(\"a\", {\n  after(res) {\n    x(`\n    b`);\n  },\n});"),
            (header.clone(), 3, "    x(`\n    b`);".to_owned())
        );
        assert_eq!(
            text("request(\"a\", {\n  after(res) {\n  },\n});"),
            (header, 3, String::new())
        );
        assert_eq!(
            text("request(\"a\", {\n  after(res) { x(); }\n});"),
            (None, 2, "x();".to_owned())
        );
        assert_eq!(
            text("request(\"a\", { after() { // note\n  x(); } });"),
            (None, 1, "// note\n  x();".to_owned())
        );
    }

    #[test]
    fn inserted_hooks_follow_the_style_of_the_script() {
        let insert = |source: &str, id: &str, slot: HookSlot| {
            let mut buf = buffer(source);
            let mut map = HookMap::new(&buf);
            map.insert_hook(&mut buf, id, slot).unwrap();
            assert_eq!(map.scan, HookMap::new(&buf).scan, "{}", buf.text());
            // Adding it again is refused.
            assert!(map.insert_hook(&mut buf, id, slot).is_err());
            buf.text().to_owned()
        };
        let after = "after(res, req, ctx) {}";
        let created = format!("request(\"a\", {{\n  {after},\n}});\n");
        for (source, gap) in [
            ("", ""),
            ("log(1);", "\n\n"),
            ("log(1);\n", "\n"),
            ("log(1);\n\n", ""),
        ] {
            assert_eq!(
                insert(source, "a", HookSlot::After),
                format!("{source}{gap}{created}")
            );
        }
        assert_eq!(
            insert("if (x) {\n\ty();\n}\n", "a", HookSlot::Before),
            "if (x) {\n\ty();\n}\n\nrequest(\"a\", {\n\tbefore(req, ctx) {},\n});\n"
        );
        let add = |object: &str| {
            let text = insert(
                &format!("request(\"a\", {object});\nz();"),
                "a",
                HookSlot::After,
            );
            text["request(\"a\", ".len()..text.len() - ");\nz();".len()].to_owned()
        };
        assert_eq!(add("{}"), format!("{{\n  {after},\n}}"));
        assert_eq!(add("{\n}"), format!("{{\n  {after},\n}}"));
        assert_eq!(
            add("{ before(req) { x(); } }"),
            format!("{{ before(req) {{ x(); }},\n  {after},\n}}")
        );
        assert_eq!(
            add("{\n    before(req) {\n    },\n}"),
            format!("{{\n    before(req) {{\n    }},\n    {after},\n}}")
        );
        assert_eq!(
            add("{\n  before(req) {} // note }\n}"),
            format!("{{\n  before(req) {{}}, // note }}\n  {after},\n}}")
        );

        // Refused where the existing code isn't understood.
        for source in [
            "request(\"a\", hooks);",
            "request(id, {});",
            "request(\"a\", {",
        ] {
            let mut buf = buffer(source);
            let mut map = HookMap::new(&buf);
            assert!(map.insert_hook(&mut buf, "a", HookSlot::After).is_err());
            assert_eq!(buf.text(), source);
        }
    }

    #[test]
    fn renaming_a_request_changes_only_its_id() {
        let source = "request('a', { after() { x('a'); } });\nrequest(\"b\", hooks);\n";
        let mut buf = buffer(source);
        let mut map = HookMap::new(&buf);
        assert!(map.rename_request(&mut buf, "a", "b").is_err());
        assert!(map.rename_request(&mut buf, "a", "no\"").is_err());
        assert!(!map.rename_request(&mut buf, "other", "new").unwrap());
        assert_eq!(buf.text(), source);

        // Works even while a hook holds half-typed code, and for hooks the card can't edit.
        map.set_body(&mut buf, "a", HookSlot::After, " if (x) { ")
            .unwrap();
        assert!(map.rename_request(&mut buf, "a", "longer").unwrap());
        assert!(map.rename_request(&mut buf, "b", "é").unwrap());
        map.set_body(&mut buf, "longer", HookSlot::After, "")
            .unwrap();
        assert_eq!(
            buf.text(),
            "request('longer', { after() {} });\nrequest(\"é\", hooks);\n"
        );
        assert_eq!(map.scan, HookMap::new(&buf).scan);

        for source in [
            "request(\"a\", {});\nrequest(\"a\", {});",
            "for (const id of ids) request(id, {});",
            "for (const id of ids) { request(id, {}); }\nrequest(\"a\", {});",
            "request(\"a\", {",
        ] {
            let mut buf = buffer(source);
            let mut map = HookMap::new(&buf);
            assert!(map.rename_request(&mut buf, "a", "c").is_err(), "{source}");
            assert_eq!(buf.text(), source);
        }
    }

    #[test]
    fn sound_allowlist_blocks_ambiguous_templates_regexes_escapes_and_dynamic_forms() {
        // Template `${...}` with ambiguous `/` must never swallow closing braces across hooks.
        let template_slash = "request(\"a\", {\n  before(req) {\n    const s = `${(() => { if (x) /`/; })()}`;\n  },\n});\nfn(() => {\n  const t = `}` // `\n  ;\n});\n";
        assert_eq!(
            blocked(template_slash, "a", HookSlot::Before).0,
            NotEditableReason::AmbiguousScript
        );

        // Regex literals after `do`, division `/`, and Unicode NBSP must not fabricate phantom hooks.
        for safe_regex in [
            "request(\"a\", {\n  before(req) {\n    do /}, after() {/.test(x); while (false);\n  },\n});\n",
            "request(\"a\", {\n  before(req) {\n    const x = a / /}, after() {/.source.length;\n  },\n});\n",
            "request(\"a\", {\n  before(req) {\n    const x = \u{00A0}/}, after() {/.test(x);\n  },\n});\n",
        ] {
            assert!(
                matches!(
                    lookup(safe_regex, "a", HookSlot::After),
                    HookLookup::Missing { .. }
                ),
                "phantom after hook in {safe_regex:?}"
            );
        }

        // Regex literals after `...` spread or `break\n` are rejected as ambiguous rather than sliced.
        for ambiguous in [
            "request(\"a\", {\n  before(req) {\n    const x = [.../}, after() {/.source];\n  },\n});\n",
            "request(\"a\", {\n  before(req) {\n    for (;;) { break\n/}, after() {/.test(x); }\n  },\n});\n",
            "let i = 1;\ni++ / request(id, { after() {} }) / 2;\n",
        ] {
            assert_eq!(
                blocked(ambiguous, "a", HookSlot::Before).0,
                NotEditableReason::AmbiguousScript,
                "{ambiguous:?}"
            );
        }

        // Escaped hook keys, `__proto__` inheritance, and unknown keys block the registration.
        for unrecognized in [
            "request(\"a\", {\n  after(res) { dead(); },\n  \"\\u0061fter\": realAfter,\n});\n",
            "const shared = { after(res) {} };\nrequest(\"a\", { __proto__: shared });\n",
        ] {
            assert_eq!(
                blocked(unrecognized, "a", HookSlot::After).0,
                NotEditableReason::UnrecognizedRegistration,
                "{unrecognized:?}"
            );
        }

        // Adjacent templates, IIFEs inside file hooks, braceless control flow/arrows, top-level
        // `this`, and top-level `${request(...)}` must be treated as dynamic registrations.
        for dynamic in [
            "request(`a``b`, { after() {} });",
            "beforeEach(function () { request(\"a\", { after() {} }); return () => {}; }());",
            "if (false) request(\"a\", { after() {} });",
            "for (const x of xs) request(\"a\", { after() {} });",
            "const f = () => request(\"a\", { after() {} });",
            "this[\"request\"](\"a\", { after() {} });",
            "const s = `${request(\"a\", { after() {} })}`;",
        ] {
            assert_eq!(
                blocked(dynamic, "a", HookSlot::After).0,
                NotEditableReason::DynamicRegistration,
                "{dynamic:?}"
            );
        }

        // Unclosed nested templates, unclosed inner quotes, and NUL bytes are invalid scripts.
        for invalid in [
            "const x = `${`y`",
            "const x = `${\"open\n}`",
            "request(\"a\", { after() {} });\n\0 broken",
        ] {
            assert_eq!(
                blocked(invalid, "a", HookSlot::After).0,
                NotEditableReason::InvalidScript,
                "{invalid:?}"
            );
        }

        // `insert_hook` rejects invalid request ids without modifying the buffer.
        let mut buf = buffer("");
        let mut map = HookMap::new(&buf);
        assert!(
            map.insert_hook(&mut buf, "bad\"id", HookSlot::After)
                .is_err()
        );
        assert!(buf.text().is_empty());
    }

    #[test]
    fn hook_text_recognizes_the_hook_created_from_typed_text() {
        let mut buf = buffer("");
        let mut map = HookMap::new(&buf);
        map.insert_hook(&mut buf, "a", HookSlot::After).unwrap();
        for content in ["x", "  x(`\n y`);\n z", "if (a) {"] {
            let HookLookup::Found { body, .. } = map.lookup("a", HookSlot::After) else {
                panic!("the hook was just added");
            };
            let mut text = HookText::new(buf.text(), &(body.start..body.start));
            map.set_body(&mut buf, "a", HookSlot::After, &text.edit(content))
                .unwrap();
            let HookLookup::Found { body, .. } = map.lookup("a", HookSlot::After) else {
                panic!("the hook is still there");
            };
            assert!(HookText::created_from(buf.text(), &body, content).is_some());
            assert!(HookText::created_from(buf.text(), &body, "other").is_none());
        }
    }

    #[test]
    fn hook_text_edits_keep_the_style_of_the_hook() {
        // Edits the `after` hook of `object`, and returns the hook with its first line number.
        let edit = |object: &str, content: &str| {
            let source = format!("request(\"a\", {object});");
            let mut buf = buffer(&source);
            let mut map = HookMap::new(&buf);
            let HookLookup::Found { body, .. } = map.lookup("a", HookSlot::After) else {
                panic!("expected an editable hook in {source:?}");
            };
            let mut text = HookText::new(&source, &body);
            let new_body = text.edit(content);
            map.set_body(&mut buf, "a", HookSlot::After, &new_body)
                .unwrap();
            let hook = buf.text()["request(\"a\", ".len()..buf.text().len() - 2].to_owned();
            let line = text.position(buf.text(), body.start).first_line;
            assert!(HookMap::new(&buf).scan.is_ok(), "{hook}");
            (hook, line)
        };

        let block = "{\n  after(res) {\n    a();\n  \n    b();\n  },\n}";
        assert_eq!(
            edit(block, "a();\n\nif (x) {\n\n  c();\n}\nb();").0,
            // The blank line that was there keeps its spaces.
            "{\n  after(res) {\n    a();\n  \n    if (x) {\n\n      c();\n    }\n    b();\n  },\n}"
        );
        assert_eq!(edit(block, "").0, "{\n  after(res) {\n\n  },\n}");
        // Lines inside a string are written exactly as shown.
        assert_eq!(
            edit(block, "a(`\n  x\n`);\nb();").0,
            "{\n  after(res) {\n    a(`\n  x\n`);\n    b();\n  },\n}"
        );

        let expanded = |code: &str| (format!("{{\n  after(res) {{\n    {code}\n  }},\n}}"), 3);
        for empty in ["{\n  after(res) {},\n}", "{\n  after(res) {\n  },\n}"] {
            assert_eq!(edit(empty, "x();"), expanded("x();"));
        }
        let one_line = "{\n  after(res) { x(); },\n}";
        assert_eq!(edit(one_line, "y();").0, "{\n  after(res) { y(); },\n}");
        assert_eq!(edit(one_line, "x(); // }"), expanded("x(); // }"));
        assert_eq!(edit(one_line, "x();\ny();"), expanded("x();\n    y();"));
        assert_eq!(
            edit("{ after() { x();\n y(); } }", "x();\n y(); // z").0,
            "{ after() { x();\n y(); // z\n} }"
        );
        assert_eq!(
            edit("{\n\tafter() {},\n}", "x();").0,
            "{\n\tafter() {\n\t\tx();\n\t},\n}"
        );
    }

    mod proptests {
        use super::*;
        use proptest::prelude::*;

        /// Valid hook bodies, including brackets hidden in literals and non-ASCII text.
        fn balanced_body() -> impl Strategy<Value = String> {
            prop::collection::vec(
                prop::sample::select(vec![
                    "\n    ",
                    " ",
                    "check(res);",
                    "if (a) { b(); }",
                    "log(\"}\");",
                    "log('é{');",
                    "log(`} ${`{ ${x}`}`);",
                    "// }\n",
                    "/* { */",
                    "x = /[}\"]/g;",
                    "y = (a) / b / 2;",
                ]),
                0..6,
            )
            .prop_map(|parts| parts.concat())
        }

        fn hook_text(form: usize, key: &str, body: &str) -> String {
            match form {
                0 => format!("{key}(res) {{{body}}}"),
                1 => format!("{key}: (res) => {{{body}}}"),
                2 => format!("{key}: function (res) {{{body}}}"),
                _ => format!("{key}: shared"),
            }
        }

        fn script() -> impl Strategy<Value = String> {
            let hook = || proptest::option::of((0usize..4, balanced_body()));
            prop::collection::vec((hook(), hook(), any::<bool>()), 1..4).prop_map(|requests| {
                let mut out = String::from("// é {\nbeforeEach((req) => { log(\"(\"); });\n");
                for (i, (before, after, swap)) in requests.into_iter().enumerate() {
                    let mut hooks: Vec<String> = [("before", before), ("after", after)]
                        .into_iter()
                        .filter_map(|(key, hook)| {
                            hook.map(|(form, body)| hook_text(form, key, &body))
                        })
                        .collect();
                    if swap {
                        hooks.reverse();
                    }
                    out.push_str(&format!(
                        "request(\"r{i}\", {{\n  {}\n}});\n",
                        hooks.join(",\n  ")
                    ));
                }
                out
            })
        }

        fn slots() -> impl Iterator<Item = (String, HookSlot)> {
            (0..3).flat_map(|i| HookSlot::ALL.map(|slot| (format!("r{i}"), slot)))
        }

        proptest! {
            #[test]
            fn balanced_edits_match_a_fresh_scan_and_keep_other_text(
                source in script(),
                edits in prop::collection::vec((0usize..3, any::<bool>(), balanced_body()), 1..5),
            ) {
                let mut buf = buffer(&source);
                let mut map = HookMap::new(&buf);
                prop_assert!(map.scan.is_ok(), "{source}");
                for (i, before, body) in edits {
                    let slot = if before { HookSlot::Before } else { HookSlot::After };
                    let id = format!("r{i}");
                    let old = buf.text().to_owned();
                    let HookLookup::Found { body: range, .. } = map.lookup(&id, slot) else {
                        prop_assert!(map.set_body(&mut buf, &id, slot, &body).is_err());
                        prop_assert_eq!(buf.text(), old);
                        continue;
                    };
                    map.set_body(&mut buf, &id, slot, &body).unwrap();
                    prop_assert_eq!(
                        buf.text(),
                        format!("{}{body}{}", &old[..range.start], &old[range.end..])
                    );
                    prop_assert_eq!(&map.scan, &HookMap::new(&buf).scan, "{}", buf.text());
                }
            }

            #[test]
            fn inserted_hooks_keep_every_other_hook_intact(
                source in script(),
                half_typed in prop::option::of((0usize..3, any::<bool>(), "[a-z{}()\"`/\n ]{0,12}")),
                inserts in prop::collection::vec((0usize..5, any::<bool>()), 1..5),
            ) {
                let slot_of = |before| if before { HookSlot::Before } else { HookSlot::After };
                let mut buf = buffer(&source);
                let mut map = HookMap::new(&buf);
                let edited = half_typed.is_some_and(|(i, before, body)| {
                    map.set_body(&mut buf, &format!("r{i}"), slot_of(before), &body).is_ok()
                });
                for (i, before) in inserts {
                    let (id, slot) = (format!("r{i}"), slot_of(before));
                    let (old, old_map) = (buf.text().to_owned(), map.clone());
                    let missing = matches!(map.lookup(&id, slot), HookLookup::Missing { .. });
                    prop_assert_eq!(map.insert_hook(&mut buf, &id, slot).is_ok(), missing);
                    if !missing {
                        prop_assert_eq!(buf.text(), old);
                        continue;
                    }
                    let HookLookup::Found { body, .. } = map.lookup(&id, slot) else {
                        panic!("the hook was just added");
                    };
                    prop_assert_eq!(&buf.text()[body.start - 1..body.end + 1], "{}");
                    for (other, slot) in slots() {
                        if let HookLookup::Found { body: was, .. } = old_map.lookup(&other, slot) {
                            let HookLookup::Found { body: now, .. } = map.lookup(&other, slot) else {
                                panic!("{other} was lost");
                            };
                            prop_assert_eq!(buf.text().get(now), Some(&old[was]));
                        }
                    }
                    if !edited {
                        prop_assert_eq!(&map.scan, &HookMap::new(&buf).scan, "{}", buf.text());
                    }
                }
            }

            #[test]
            fn hook_text_is_lossless_and_shows_what_was_typed(
                source in script(),
                contents in prop::collection::vec(
                    prop_oneof![balanced_body(), "[a-zé{}()\"`/\n ]{0,16}"],
                    0..4,
                ),
            ) {
                let map = HookMap::new(&buffer(&source));
                for (id, slot) in slots() {
                    let HookLookup::Found { body, .. } = map.lookup(&id, slot) else {
                        continue;
                    };
                    let mut text = HookText::new(&source, &body);
                    let original = text.content().to_owned();
                    for content in &contents {
                        let written = text.edit(content);
                        // The body holds exactly the typed lines, whatever their indent.
                        let code = |text: &str| -> Vec<String> {
                            text.trim().split('\n').map(|line| line.trim().to_owned()).collect()
                        };
                        prop_assert_eq!(code(&written), code(content));
                        // Nothing on the last line can hide the closing brace.
                        prop_assert!(!written.rsplit('\n').next().unwrap().contains("//"));
                        let new_source =
                            format!("{}{written}{}", &source[..body.start], &source[body.end..]);
                        let line = text.position(&new_source, body.start).first_line;
                        if let Some(first) = content.split('\n').next() {
                            let shown = new_source.split('\n').nth(line - 1).unwrap();
                            prop_assert!(shown.contains(first.trim()), "{shown:?} {first:?}");
                        }
                    }
                    prop_assert_eq!(text.edit(&original), &source[body]);
                }
            }

            #[test]
            fn arbitrary_edits_keep_every_other_hook_intact(
                source in script(),
                edits in prop::collection::vec((0usize..3, any::<bool>(), "[a-zé{}()\"`/\n ]{0,12}"), 1..5),
            ) {
                let mut buf = buffer(&source);
                let mut map = HookMap::new(&buf);
                for (i, before, body) in edits {
                    let edited = (
                        format!("r{i}"),
                        if before { HookSlot::Before } else { HookSlot::After },
                    );
                    let old = buf.text().to_owned();
                    let old_map = map.clone();
                    if map.set_body(&mut buf, &edited.0, edited.1, &body).is_err() {
                        continue;
                    }
                    for (id, slot) in slots() {
                        match (old_map.lookup(&id, slot), map.lookup(&id, slot)) {
                            (
                                HookLookup::Found { body: was, .. },
                                HookLookup::Found { body: now, .. },
                            ) => {
                                // `get` also checks bounds and UTF-8 boundaries.
                                let expected = if (&id, slot) == (&edited.0, edited.1) {
                                    body.as_str()
                                } else {
                                    &old[was]
                                };
                                prop_assert_eq!(buf.text().get(now), Some(expected));
                            }
                            (
                                HookLookup::NotEditable { at: was, .. },
                                HookLookup::NotEditable { at: now, .. },
                            ) => prop_assert_eq!(&buf.text()[now..][..5], &old[was..][..5]),
                            (HookLookup::Missing { .. }, HookLookup::Missing { .. }) => {}
                            (was, now) => prop_assert!(false, "{was:?} became {now:?}"),
                        }
                    }
                }
            }

            #[test]
            fn scanning_arbitrary_text_never_panics_and_stays_in_bounds(
                source in prop_oneof![
                    any::<String>(),
                    prop::collection::vec(
                        prop::sample::select(vec![
                            "request", "(", ")", "\"a\"", ",", "{", "}", "before", "after", ":",
                            "=", ">", "function", "async", "...", "[", "]", "`", "${", "/", "'",
                            "\\", "é", "\n", " ", "*", "+",
                        ]),
                        0..40,
                    )
                    .prop_map(|parts| parts.concat()),
                ],
            ) {
                let map = HookMap { revision: 0, scan: scan(&source) };
                for id in ["a", "new"] {
                    for slot in HookSlot::ALL {
                        match map.lookup(id, slot) {
                            HookLookup::Found { body, .. } => {
                                prop_assert!(source.get(body.clone()).is_some());
                                prop_assert_eq!(source[..body.start].chars().next_back(), Some('{'));
                                prop_assert_eq!(source[body.end..].chars().next(), Some('}'));
                            }
                            HookLookup::Missing {
                                insert: InsertPoint::InRequest { at, .. }
                                    | InsertPoint::NewRequest { at },
                            }
                            | HookLookup::NotEditable { at, .. } => {
                                prop_assert!(source.get(at..).is_some());
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::*;

    /// Any text a buffer can hold is far below this, so sums can't overflow.
    const MAX_LEN: usize = isize::MAX as usize;

    fn any_range() -> Range<usize> {
        let start: usize = kani::any();
        let end: usize = kani::any();
        kani::assume(start <= end && end <= MAX_LEN);
        start..end
    }

    #[kani::proof]
    fn shifted_offsets_stay_ordered_and_in_bounds() {
        let edited = any_range();
        let len: usize = kani::any();
        let new_len: usize = kani::any();
        kani::assume(edited.end <= len && len <= MAX_LEN && new_len <= MAX_LEN);
        let after_len = len - (edited.end - edited.start) + new_len;

        let a: usize = kani::any();
        let b: usize = kani::any();
        kani::assume(a <= b && b <= len);
        let (shifted_a, shifted_b) = (
            shift_offset(a, &edited, new_len),
            shift_offset(b, &edited, new_len),
        );
        assert!(shifted_a <= shifted_b);
        assert!(shifted_b <= after_len);
        // Text outside the edit keeps its distance to the nearer end of the script.
        if a <= edited.start {
            assert_eq!(shifted_a, a);
        }
        if b > edited.start && b >= edited.end {
            assert_eq!(after_len - shifted_b, len - b);
        }
    }

    #[kani::proof]
    fn shifted_bodies_keep_their_length() {
        let edited = any_range();
        let body = any_range();
        let new_len: usize = kani::any();
        kani::assume(new_len <= MAX_LEN);
        // Hook bodies are separated by at least their own braces.
        kani::assume(body == edited || body.end < edited.start || edited.end < body.start);

        let shifted = shift_body(body.clone(), &edited, new_len);
        let expected = if body == edited {
            new_len
        } else {
            body.end - body.start
        };
        assert_eq!(shifted.end - shifted.start, expected);
    }
}
