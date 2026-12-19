# Plan: Raw Mode JS Scripting Experience

Improve the JavaScript authoring experience for `<file>.http.js` sidecars (and general Raw-mode editing) in Posterman through API hints, code snippets, editor ergonomics, context-aware autocomplete, and live diagnostics—while keeping Posterman's lightweight, plain-text, zero-LSP architecture intact.

---

## Guiding Constraints & Invariants

All changes must preserve Posterman's core invariants (see `AGENTS.md` and `docs/scripting.md`):

1. **Core / UI separation:** All API catalogs, snippet templates, completion logic, text-editing transforms, and static/syntax diagnostics live in `posterman-core` with zero `egui`/`eframe` dependencies. `posterman-egui` handles rendering, input routing, and caching only.
2. **Feature-gate safety:** `posterman-core` must continue compiling and passing tests **without** `--features scripting`. Engine-neutral catalog, snippets, completions, and static lints compile unconditionally; only the QuickJS compile-only syntax check is gated behind `#[cfg(feature = "scripting")]`.
3. **Zero automatic execution:** Live diagnostics must **never** execute sidecar JavaScript on file open, keystroke, save, or environment switch. QuickJS syntax validation must use compile-only mode (`JS_EVAL_FLAG_COMPILE_ONLY`) on a bounded runtime.
4. **Secret safety:** Completions and tooltips for `vars.*` may suggest variable **names** from `known_vars`, but must **never** display or leak values from `.env.local` or secret-named process/script variables.
5. **Plain-text & lossless I/O:** No hidden `.posterman` metadata or generated `.d.ts` files are written into workspaces. Text transforms (snippets, auto-indent, comments) preserve the buffer's line ending style (`\n` vs `\r\n`) and never break `EditorBuffer` dirty/revision tracking.
6. **Frame-loop performance:** Zero per-frame disk I/O or full-file re-parsing when idle. Reuse `EditorCaches`, `HighlightCache`, and revision-keyed/debounced state.
7. **Pragmatic `egui::TextEdit` scope (no multi-tabstop snippet sessions):** Multi-tabstop snippet placeholders (`$1` → `Tab` → `$2`) are fragile on top of `egui::TextEdit` and tend to fight its built-in undo stack and key handling. Snippets intentionally use **single cursor placement** (or selecting a single placeholder token such as `"token"`) via `TextEditState`—capturing ~90% of the benefit with much simpler, more reliable behavior.

---

## Architecture Overview

```text
crates/posterman-core/src/
  script/
    catalog.rs          # Phase 1: Canonical API docs, signatures, matchers, directives & snippet templates
    complete.rs         # Phase 3: Cursor-context classifier & ranked completion engine
    diagnostics.rs      # Phase 3: Directive checks, static lints & #[cfg(feature = "scripting")] compile-only syntax check
    mod.rs              # Re-export new submodules
  editor_ops.rs         # Phase 2: Pure UTF-8/char-index text transforms (auto-indent, Tab/Shift+Tab, toggle comment, bracket matching)
  json_tree.rs          # Phase 1: Format JSON node path/value as JS `expect(...)` and `vars.set(...)` expressions

crates/posterman-egui/src/
  js_tooltip.rs         # Phase 1: Hover API docs & directive hints (reuses HighlightCache + byte_offset_at_pointer)
  js_snippets.rs        # Phase 1: Header Snippets menu, dynamic `# @name` hook stubs, and Quick API Reference (`?`) popover
  completion_popup.rs   # Phase 3: Caret-anchored floating autocomplete UI + keyboard routing
  editor.rs             # Phases 1–3: Integrate raw ergonomics, bracket/active-line/diagnostic painting, cursor helpers
  app/
    editor_caches.rs    # Phases 1 & 3: Cached paired `.http` metadata (`# @name` IDs, block list, `@var` names) + debounced diagnostics cache
    panels.rs           # Phases 1 & 3: Wire JS header controls (Snippets, `?` Ref, Re-run request picker) & editor overlays
    mod.rs              # Phase 1: Extend `start_paired_http_request` to accept an explicit target block index
  response/
    json_view.rs        # Phase 1: Add "Copy as expect(...)" and "Copy as vars.set(...)" to JSON row context menu
```

---

## Phase 1: Discovery, Hints & Workflow Helpers

Low-risk, high-value improvements that require minimal changes to `egui::TextEdit` internals.

### 1.1 Scripting API & Snippet Catalog (`posterman-core/src/script/catalog.rs`)

Create a single, compile-time source of truth describing Posterman's scripting surface (kept in sync with `crates/posterman-core/src/script/prelude.js` and `docs/scripting.md`):

- **Data types:**
  - `ApiDoc`: `{ name, qualified_name, signature, summary, return_type, category, read_only_in_after: bool, example }`
  - `ApiReceiver`: `Global | Req | Res | Ctx | Vars | Crypto | Base64 | Url | Console | Posterman | Expect`
  - `SnippetCategory`: `Hooks | Assertions | Variables | HeadersAndQuery | AuthAndCrypto | Directives`
  - `SnippetTemplate`: `{ id, label, trigger, category, description, body, cursor_marker }`
    - `body` uses a single cursor marker (`$0`) or single selected placeholder token (e.g., `${0:token}`)—intentionally **no multi-tabstop (`$1` → `Tab` → `$2`) state machine** to stay compatible with `egui::TextEdit`'s undo stack—resolved by a pure helper `expand_snippet(template, indent, line_ending) -> ExpandedSnippet { text, cursor_char_offset, select_len }`.
- **Coverage:**
  - Globals: `beforeEach`, `afterEach`, `onError`, `request`, `vars`, `test`, `expect`, `fail`, `log`, `console`, `crypto`, `base64`, `url`, `now`, `posterman`.
  - All `req.*`, `res.*`, `ctx.*`, `vars.*`, `crypto.*`, `base64.*`, `url.*`, `console.*`, `posterman.*` members.
  - All `expect(...)` matchers (`toBe`, `toEqual`, `toContain`, `toMatch`, `toBeTruthy`, `toHaveKey`, `toHaveLength`, `toBeOneOf`, `toBeType`, `toBeGreaterThan`, `toBeLessThan`, plus `.not`).
  - Directives: `// @timeout <ms>` (`50`–`2000` ms), `// @memory <MiB>` (`8`–`64` MiB).
  - Starter recipes:
    - `beforeEach` / `afterEach` / `onError` / `request(id, { before, after })`
    - Status 200 + JSON field `test()` / `expect()`
    - Extract JSON field into `vars.set(...)`
    - Set `Authorization: Bearer ${vars.require("token")}`
    - HMAC-SHA256 request signing (`now()`, `crypto.hmacSha256`)
    - Guard dangerous request on `ctx.env === "prod"` with `req.abort(...)`
    - Leading `// @timeout 1500` directive
- **Dynamic stub helper:**
  - `request_hook_stub(id: &str) -> ExpandedSnippet` using the same safe JSON quoting as `discover::scaffold_sidecar`.
- **Unit tests:**
  - Verify every global listed in `highlight::js::is_js_posterman_global` has a matching `ApiDoc` entry (prevents drift).
  - Verify `expand_snippet` preserves `\r\n` vs `\n`, indents multi-line bodies cleanly, and computes accurate UTF-8 `cursor_char_offset`.

### 1.2 Paired `.http` Metadata Cache (`posterman-egui/src/app/editor_caches.rs`)

When editing `<file>.http.js` with an existing paired `<file>.http`, cache parsed metadata from the paired `.http` file without reading disk every frame:

- Add `CachedPairedHttpMeta` keyed by `(tree_revision, sidecar_path)` (and refreshed on file open / save / explorer refresh):
  - `blocks: Vec<PairedRequestSummary>` (`{ index, name, request_id: Option<String>, method }`)
  - `request_ids: Vec<String>` (deduplicated `# @name` values in file order)
  - `file_var_names: BTreeSet<String>` (`env::file_variable_names_lossy` on the paired `.http`)
- Read the paired `.http` file strictly via `fs_safe::read_workspace_utf8_optional` (respecting workspace containment, symlink rejection, and the 8 MiB text cap).

### 1.3 JS Hover API Tooltips (`posterman-egui/src/js_tooltip.rs`)

Mirror `variable_tooltip.rs` for `SyntaxKind::Js`:

- Reuse `variable_tooltip::byte_offset_at_pointer` (promote to `pub(crate)` or move to `editor.rs`) and `HighlightCache::span_at_byte`.
- Resolve what's under the pointer:
  1. **Comment directive:** If inside a `TokenKind::Comment` starting with `// @timeout` or `// @memory`, show directive docs & allowed range.
  2. **Member expression (`receiver.member`):** Walk backward over `.` to inspect the receiver token (`req`, `res`, `ctx`, `vars`, `crypto`, `base64`, `url`, `console`, `posterman`, or `expect(...)` / `.not`) and look up `(receiver, member)` in `catalog`.
  3. **Global identifier:** Look up bare identifier in `catalog` globals.
  4. **Variable name inside `vars.get("...")` / `vars.require("...")`:** Optionally reuse `variable_tooltip` layer inspection (with identical secret masking!) to show which layer provides that variable right inside the script.
- Render using the same compact `on_hover_ui_at_pointer` styling as `variable_tooltip.rs`: monospace signature header, 1–2 line description, return type / mutability note (e.g., *"Read-only in after/onError hooks"*).
- Hook into `editor::show_with_tooltip` when `buffer.syntax_kind() == SyntaxKind::Js`.

### 1.4 Header `Snippets` Menu & Quick API Reference Popover (`posterman-egui/src/js_snippets.rs`)

Add two lightweight controls to the editor header in `panels.rs` when `buffer.syntax_kind() == SyntaxKind::Js`:

1. **`+ Snippet` dropdown button:**
   - **Dynamic section (top, when paired `.http` has unhooked `# @name` IDs):** *"Add hook for `# @name`"* listing request IDs present in the paired `.http` file that do not yet appear in `request("<id>", ...)` in the current `.http.js` buffer.
   - **Categorized recipes:** Hooks, Assertions, Variables, Headers & Query, Auth & Crypto, Directives. Hovering an item previews its snippet code in a tooltip.
   - Clicking an item inserts the expanded snippet at the current caret (or appends cleanly with a blank line for top-level hooks when the caret is at EOF), marks `EditorBuffer` dirty, and repositions the caret/selection via `TextEditState` (matching `pending_raw_jump` in `panels.rs`).
2. **`?` (API Reference) popover button:**
   - Compact filterable popup (search input + grouped list of `req`, `res`, `ctx`, `vars`, `expect`, helpers, directives).
   - Clicking any entry inserts its call template at the cursor (or copies to clipboard on right-click / secondary icon).

### 1.5 Paired `.http` Request Picker on `Re-run` (`posterman-egui/src/app/panels.rs`, `app/mod.rs`)

Currently, editing `users.http.js` shows a single `Re-run <last_request>` button that always runs `last_http_block` (or block `0`).

- Convert the button into a compact split action when the paired `.http` has `> 1` request blocks:
  - Primary click: re-runs the currently selected target request (defaulting to `last_http_block`, same as today).
  - Adjacent chevron dropdown: lists all requests in the paired `.http` file (`METHOD title` + `# @name` badge if present). Selecting one updates `last_http_block` and immediately triggers `start_paired_http_request(ctx, http_path, Some(index))`.
- Extend `PostermanApp::start_paired_http_request` to accept `explicit_index: Option<usize>`.

### 1.6 Response JSON Tree → Script Bridge (`posterman-core/src/json_tree.rs`, `posterman-egui/src/response/json_view.rs`)

In `json_tree.rs`:
- Add `js_property_access(base: &str, json_path: &str) -> String`: converts a `JsonTree::json_path` (e.g. `$.data.users[0].access-token`) into valid JS (`res.json().data.users[0]["access-token"]`).
- Add `format_js_expect(node_id) -> String`:
  - Primitives (string/number/bool/null): `expect(res.json().path).toBe(<js_literal>);`
  - Arrays: `expect(res.json().path).toHaveLength(<len>);`
  - Objects: `expect(res.json().path).toBeType("object");`
- Add `format_js_vars_set(node_id) -> String`:
  - Suggests a sanitized variable name from the leaf key (or `"value"`), e.g., `vars.set("access_token", res.json().access_token);`.

In `response/json_view.rs`:
- Add **`Copy as expect(...)`** and **`Copy as vars.set(...)`** items to `show_json_row_context_menu` right below `Copy response ref`.

---

## Phase 2: Raw Editor Ergonomics

Pure, well-tested editing behaviors that make typing JS (and `.http`/`.env`) in Raw mode feel like a real code editor instead of a plain textarea.

### 2.1 Pure Text Transforms (`posterman-core/src/editor_ops.rs`)

Implement all editing transformations as pure functions operating on `(&str, CharSelection)` returning `TextTransform { text, new_selection }` (all UTF-8 safe using char indices matching `egui::text::CCursor`):

- **Line-ending detection:** Detect dominant line ending (`\r\n` vs `\n`) from the buffer so inserted newlines always match the file.
- **Auto-indent on `Enter`:**
  - Preserve leading indentation of the current line.
  - Increase indent by 2 spaces if the trimmed prefix before the cursor ends with `{`, `(`, or `[`.
  - **Smart brace split:** When cursor is strictly between `{` and `}` (or `(` and `)`, `[` and `]`), expand into 3 lines with the cursor indented on the middle line and the closing delimiter aligned with the opening line.
- **`Tab` / `Shift+Tab` indentation (2 spaces):**
  - Collapsed cursor + `Tab`: insert 2 spaces (or spaces to next 2-space tab stop).
  - Multi-line selection + `Tab`: prepend 2 spaces to every non-empty selected line and adjust selection bounds.
  - `Shift+Tab` (single or multi-line): remove up to 2 leading spaces (or 1 leading `\t`) from each touched line.
- **`Ctrl+/` (`Cmd+/` on macOS) toggle line comments:**
  - Comment prefix by `SyntaxKind`: `// ` for `Js`, `# ` for `Http` and `Env`, disabled for `Plain`.
  - If all non-empty selected lines start with the comment prefix (after indentation), uncomment them; otherwise comment them aligned to the minimum indentation of the selection.
- **Auto-close & overtype pairs (JS mode, opt-in/conservative):**
  - Typing `(`, `{`, `[`, `"`, `'`, `` ` `` when followed by whitespace, newline, or closing delimiter inserts the matching closer and places cursor inside.
  - Typing a closing delimiter when the character immediately after cursor already matches it skips over instead of duplicating.
  - `Backspace` immediately between an empty pair (`()`, `{}`, `[]`, `""`, `''`, `` `` ``) deletes both characters.
  - Typing an opening delimiter with an active non-empty selection wraps the selection.
- **Matching bracket lookup:**
  - `find_matching_bracket(text: &str, cursor_char: usize, spans: &[Span]) -> Option<(usize, usize)>`: scans `()`, `{}`, `[]` while skipping tokens inside `TokenKind::String` and `TokenKind::Comment` (reusing `HighlightCache` spans!).

### 2.2 Integration in `posterman-egui/src/editor.rs`

- **Pre-`TextEdit` key interception:**
  - Only when the editor widget currently has focus (`ui.ctx().memory(|m| m.has_focus(id))`) AND no modal or completion popup is consuming the key:
  - Read `TextEditState::load(ui.ctx(), id)` to inspect current `CCursorRange`.
  - Consume matching key events (`Enter`, `Tab`, `Shift+Tab`, `Ctrl+/`, pair-backspace, pair-char) via `ui.ctx().input_mut(|i| ...)` before `TextEdit::show`, apply the `editor_ops` transform to `EditorBuffer`, write back the updated `CCursorRange` into `TextEditState`, and mark `changed = true`.
  - **Undo note:** Verify interaction with `egui::TextEdit`'s built-in undoer (`TextEditState::undoer`). Feed transformed snapshots cleanly into `TextEditState`'s undoer (or ensure edits push a valid undo point) and add an automated test verifying `Ctrl+Z` reverts an auto-indent / snippet / comment toggle cleanly.
- **Visual polish painted over/behind the galley (clipped to viewport):**
  - **Active line highlight:** Paint a subtle translucent rect across the current logical line (respecting word wrap so all wrapped rows of the active logical line are tinted) + accent-colored active line number in the gutter.
  - **Matching bracket highlight:** When cursor is adjacent to `()[]{}` in JS/JSON/HTTP, paint subtle bordered rects around both matching glyphs using `galley.pos_from_cursor(...)`.

---

## Phase 3: Caret-Anchored Autocomplete & Live Diagnostics

### 3.1 Context-Aware Completion Engine (`posterman-core/src/script/complete.rs`)

Pure, fast (<1 ms) completion resolver driven by `(source: &str, cursor_byte: usize, spans: &[Span], context: CompletionContext)`:

- `CompletionContext`:
  - `paired_request_ids: &[String]` (`# @name` IDs from paired `.http`)
  - `known_vars: Option<&BTreeSet<String>>` (names only—file `@var`, env, script overlay, process)
- **Cursor context classification** (using lexed spans so we know accurately whether the cursor is in code, a string literal, or a comment):
  1. **Leading comment (`// @...`):** Suggest `@timeout`, `@memory`.
  2. **String literal inside a known call:**
     - `request("<prefix>` → `paired_request_ids` (marking IDs already hooked in this file lower in rank or tagged *"already hooked"*).
     - `vars.(get|require|set|unset)("<prefix>` → `known_vars` (names only).
     - `(req|res).(header|allHeaders|setHeader|addHeader|removeHeader)("<prefix>` → curated common HTTP header names (`Authorization`, `Content-Type`, `Accept`, `X-Request-Id`, `Cache-Control`, `User-Agent`, etc.).
     - `expect(...).toBeType("<prefix>` → `"string"`, `"number"`, `"boolean"`, `"object"`, `"array"`, `"null"`, `"undefined"`, `"function"`.
  3. **Member access (`<receiver>.<prefix>`):**
     - Direct receiver: `req.`, `res.`, `ctx.`, `vars.`, `crypto.`, `base64.`, `url.`, `console.`, `posterman.`.
     - Chained `expect(...).` and `expect(...).not.` (detected via lightweight backward balanced-paren scan over tokens).
     - Hook-parameter aliasing awareness: also recognize the actual parameter names declared on the enclosing `beforeEach((r, c) => ...)` / `after(resp, rq, cx)` so users who rename `req` → `r` or `res` → `resp` still get completions.
  4. **Identifier / statement position (`<prefix>`):**
     - Rank matching Posterman globals, snippet triggers, and JS keywords using `fuzzy-matcher` (already a dependency in `posterman-core`).
- **Output:** `CompletionList { replace_range: Range<usize>, items: Vec<CompletionItem> }` where each `CompletionItem` carries `label`, `kind` (Function / Property / Snippet / RequestId / Variable / Header / Matcher / Directive), `detail` (short signature), `doc`, `insert_text`, and `cursor_offset`.

### 3.2 Floating Caret-Anchored Completion Popup (`posterman-egui/src/completion_popup.rs`)

- **State (`CompletionPopupState` owned by `PostermanApp`):**
  - `active: bool`, `buffer_path`, `trigger_revision: u64`, `selected_index: usize`, `items: Vec<CompletionItem>`, `replace_range`, `dismissed_at_cursor: Option<usize>`.
- **Triggering:**
  - Auto-open on typing `.`, typing inside `request("` / `vars.get("` / `req.setHeader("`, typing `// @`, or after typing ≥ 2 identifier characters in JS mode.
  - Manual open anytime via `Ctrl+Space`.
  - Auto-dismiss on `Escape`, focus loss, clicking outside, moving cursor out of `replace_range`, or when `items` becomes empty.
- **Keyboard routing (intercepted before `TextEdit::show` when active):**
  - `Down` / `Up`: cycle selection (wrapping).
  - `Tab` or `Enter`: accept selected item, splice `insert_text` over `replace_range`, reposition caret via `TextEditState`, close popup.
  - `Escape`: close popup and record `dismissed_at_cursor` so it doesn't immediately reopen until the user types again.
- **Positioning & rendering:**
  - Compute caret rect in screen coordinates from `output.galley.pos_from_cursor(ccursor) + output.galley_pos.to_vec2()`.
  - Anchor an `egui::Area` (`egui::Order::Foreground`, `interactable(true)`) directly below the caret, flipping above if near the bottom of the viewport and clamping horizontally within the window rect.
  - Render compact list (max ~8 visible rows in a scrollable frame) with kind badge, monospace label, muted signature detail, and a small side/footer description strip for the highlighted item.

### 3.3 Live Diagnostics Engine (`posterman-core/src/script/diagnostics.rs`)

Pure diagnostic analyzer returning `Vec<ScriptDiagnostic>`:

- `ScriptDiagnostic`: `{ line: usize (1-based), col: Option<usize>, severity: DiagnosticSeverity (Error | Warning), code: &'static str, message: String }`
- **Always-on checks (no `scripting` feature needed, zero execution):**
  1. **Directive checks:** Reuse `discover::parse_directives` logic (refactored to expose line-numbered errors/warnings, including clamping warnings when `@timeout` or `@memory` is out of range).
  2. **Static JS hook checks** (lightweight token/span scanner over `highlight::js::js_spans`):
     - `async` callback passed to `beforeEach`, `afterEach`, `onError`, or `request(..., { async before/after/onError })` → Error: *"Posterman script hooks must be synchronous; async hooks fail at runtime."*
     - Duplicate top-level `beforeEach`, `afterEach`, or `onError` calls → Error.
     - Duplicate `request("<id>", ...)` registrations for the same ID → Error.
     - Unmatched `request("<id>", ...)` where `<id>` is not in `paired_request_ids` (when a paired `.http` exists) → Warning: *"No `# @name <id>` found in `<file>.http`."*
     - `vars.set("<name>", ...)` where `<name>` is in `paired_file_var_names` → Warning: *"Shadowed by `@<name>` in `<file>.http` (file variables take precedence)."*
     - Unknown keys inside `request(id, { ... })` object literal (anything outside `before`, `after`, `onError`) → Error.
- **Compile-only QuickJS syntax check (`#[cfg(feature = "scripting")]`):**
  - Run a bounded QuickJS runtime with **compile-only** parsing (`JS_EVAL_FLAG_COMPILE_ONLY`, strict mode, filename set to the script's POSIX path) so syntax errors are caught with exact line numbers **without ever executing top-level code**.
  - Verify `rquickjs 0.15`'s exact compile-only API during implementation (using `rquickjs::qjs::JS_Eval` with `JS_EVAL_FLAG_COMPILE_ONLY | JS_EVAL_FLAG_STRICT` inside `ctx.with(...)` if `EvalOptions` does not expose `compile_only`, and freeing the resulting bytecode value immediately).
  - Cap source check at `discover::MAX_SCRIPT_BYTES` (1 MiB) and use a short interrupt deadline (e.g., 100 ms) + small memory cap (16 MiB) so pathological inputs can never stall the UI.
- **Debouncing in `EditorCaches`:**
  - Track `(path, buffer_revision, paired_http_rev)` and run diagnostics only after ~250 ms of typing inactivity (or immediately on file open / save), requesting a repaint via `ctx.request_repaint_after(...)` while a debounce timer is pending.

### 3.4 Inline Diagnostic Markers & Runtime Error Highlight (`posterman-egui/src/editor.rs`, `panels.rs`)

- **Gutter & row rendering:**
  - Pass `&[EditorLineMarker]` (`{ line: usize, severity, message }`) into `editor::show_slice` / `editor::show_with_tooltip`.
  - Merge live `ScriptDiagnostic` items with the latest runtime error/failed-test locations from `self.session.response.script_report` (when `report.script_path == buffer.path()` and buffer hasn't diverged, or clearly marked as *"Last run"*).
  - Paint a subtle red/amber background wash on flagged lines and a small colored dot/bar in the line-number gutter.
  - Hovering the gutter marker or the flagged line shows the diagnostic message(s) in a tooltip.
- **Editor header summary pill:**
  - Show a compact clickable `N errors` / `N warnings` pill in the `.http.js` header when diagnostics are non-empty; clicking cycles/jumps to the next diagnostic line using `pending_raw_jump`.

---

## Testing & Verification Plan

All tests live in inline `#[cfg(test)]` modules (no `tests/` directories) and run headlessly.

### Unit tests (`posterman-core`)
- `script::catalog::tests`: catalog completeness vs `highlight::js::is_js_posterman_global`, snippet expansion with LF/CRLF and indentation, safe ID quoting.
- `json_tree::tests`: JS property path escaping (valid identifiers vs hyphenated/space keys vs array indices), `format_js_expect` for all JSON types, `format_js_vars_set` variable name sanitization.
- `editor_ops::tests`: auto-indent on `{`/`(`/`, smart brace split, `Tab` / `Shift+Tab` single & multi-line, `Ctrl+/` comment/uncomment for JS/HTTP/Env, auto-close & overtype pairs, bracket matching skipping strings and comments, UTF-8 / emoji / CRLF preservation.
- `script::complete::tests`: global & member completions, `expect(...).not.` chain, parameter aliasing (`beforeEach((r, c) => r.)`), string-context completions (`request("`, `vars.get("`, `req.setHeader("`, `toBeType("`), comment directive completions, secret-value non-leakage.
- `script::diagnostics::tests`: directive errors & range warnings, `async` hook detection, duplicate hook / request ID detection, unmatched `# @name` warning, `@var` shadowing warning, and (`#[cfg(feature = "scripting")]`) compile-only syntax error reporting + proof that top-level side effects (e.g., infinite loop or `throw` inside top-level code) are **never executed**.

### Headless UI tests (`posterman-egui`, `egui_kittest::Harness`)
Extend `crates/posterman-egui/src/app/ui_tests/scripts.rs` (and `response.rs` for JSON copy actions):
- Hovering `req.setHeader` / `// @timeout` in `.http.js` renders API tooltip without mutating buffer.
- Opening `Snippets` menu shows unhooked `# @name` stubs from paired `.http`, inserts snippet cleanly at cursor, marks buffer dirty.
- Quick API Reference (`?`) popover filters and inserts into buffer.
- `Re-run` request picker lists all blocks from paired `.http` and sends the chosen request against `TestServer`.
- JSON tree right-click `"Copy as expect(...)"` and `"Copy as vars.set(...)"` produce expected clipboard text.
- Raw editor `Enter` auto-indent, `Tab`/`Shift+Tab`, and `Ctrl+/` toggle comment + `Ctrl+Z` undo.
- Typing `req.` opens completion popup, `Down` + `Enter` inserts member, `Escape` dismisses.
- Typing a JS syntax error or unmatched `request("typo", ...)` displays header diagnostic pill and jumps on click.

### CI verification commands (run after every phase)
```sh
cargo fmt --check
cargo check -p posterman-core --locked
cargo test -p posterman-core --locked
cargo test -p posterman-core --features scripting --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --locked --release
```

---

## Delivery Order & Review Checkpoints

1. **PR / Checkpoint 1 (Phase 1):** `catalog.rs` + JS hover tooltips + `Snippets` & `?` popovers + paired `.http` `Re-run` picker + JSON tree copy-as-script helpers.
2. **PR / Checkpoint 2 (Phase 2):** `editor_ops.rs` + raw editor auto-indent, `Tab`/`Shift+Tab`, `Ctrl+/`, auto-pairs, active-line & bracket highlights.
3. **PR / Checkpoint 3 (Phase 3):** `complete.rs` + floating caret-anchored completion popup + `diagnostics.rs` + inline diagnostic markers & header pill.
