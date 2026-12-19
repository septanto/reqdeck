# Plan: Raw Mode JS Scripting Experience

Improve the JavaScript authoring experience for `<file>.http.js` sidecars (and general Raw-mode editing) in Posterman through API hints, code snippets, editor ergonomics, context-aware autocomplete, and live diagnostics—while keeping Posterman's lightweight, plain-text, zero-LSP architecture intact.

## Status

- **Phase 1 (Discovery, Hints & Workflow Helpers):** Completed in PR #43 (`aa3182c`) and adapted to the retained code editor in PR #44 (`f2d05bf`).
- **Prerequisite Rework (Retained `CodeEditor`):** Completed in PR #44 (`f2d05bf`). Raw mode no longer uses `egui::TextEdit`; it now runs on Posterman's custom retained, virtualized `CodeEditor` (`posterman-core::code_editor` + `posterman-egui::code_editor`) with UTF-8 byte-offset `Selection`, `LineIndex`, coalescing `EditHistory`, per-line `LineGalleyCache`, `PaintOverlayFn`, and active-line/gutter highlighting already in place.
- **Phase 2 (Raw Editor Ergonomics):** Next up — updated below to build directly on `code_editor`.
- **Phase 3 (Caret-Anchored Autocomplete & Live Diagnostics):** Planned — updated below to integrate with `CodeEditorState`, `CodeEditorOutput`, and `paint_editor`.

---

## Guiding Constraints & Invariants

All changes must preserve Posterman's core invariants (see `AGENTS.md` and `docs/scripting.md`):

1. **Core / UI separation:** All API catalogs, snippet templates, completion logic, text-editing transforms, and static/syntax diagnostics live in `posterman-core` with zero `egui`/`eframe` dependencies. `posterman-egui` handles rendering, input routing, and caching only.
2. **Feature-gate safety:** `posterman-core` must continue compiling and passing tests **without** `--features scripting`. Engine-neutral catalog, snippets, completions, and static lints compile unconditionally; only the QuickJS compile-only syntax check is gated behind `#[cfg(feature = "scripting")]`.
3. **Zero automatic execution:** Live diagnostics must **never** execute sidecar JavaScript on file open, keystroke, save, or environment switch. QuickJS syntax validation must use compile-only mode (`JS_EVAL_FLAG_COMPILE_ONLY`) on a bounded runtime.
4. **Secret safety:** Completions and tooltips for `vars.*` may suggest variable **names** from `known_vars`, but must **never** display or leak values from `.env.local` or secret-named process/script variables.
5. **Plain-text & lossless I/O:** No hidden `.posterman` metadata or generated `.d.ts` files are written into workspaces. In-memory `EditorBuffer` text is `\n`-normalized while `EditorBuffer::save` preserves UTF-8 BOMs and original LF/CRLF/mixed line endings; all editor mutations must route through `code_editor::ops::apply_replace` so `LineIndex`, `EditHistory`, and `EditorBuffer::revision()` stay in sync.
6. **Frame-loop performance:** Zero per-frame disk I/O or full-file re-parsing when idle. Reuse `EditorCaches`, `LineGalleyCache`, `LineHeightTable`, and revision-keyed/debounced state; paint overlays only for `visible_lines`.
7. **Pragmatic snippet scope (single cursor/selection):** Snippets use single cursor placement or single placeholder selection (`Selection::new(start, end)`) via `CodeEditorState::insert_snippet` as a single non-coalescing undo group in `EditHistory`—avoiding a multi-tabstop (`$1` → `Tab` → `$2`) session state machine unless needed later.

---

## Architecture Overview

```text
crates/posterman-core/src/
  script/
    catalog.rs              # [Done - Phase 1] Canonical API docs, signatures, matchers, directives & snippet templates
    complete.rs             # [Phase 3] Cursor-context classifier & ranked completion engine (UTF-8 byte offsets)
    diagnostics.rs          # [Phase 3] Directive checks, static lints & #[cfg(feature = "scripting")] compile-only syntax check
    mod.rs                  # Re-export new submodules
  code_editor/
    ops.rs                  # [Phase 2] Extend existing byte-offset ops (auto-indent, Tab/Shift+Tab, toggle comment, auto-pairs)
    brackets.rs             # [Phase 2] Matching bracket lookup skipping TokenKind::String & TokenKind::Comment spans
    mod.rs                  # Re-export bracket matching helper
  json_tree.rs              # [Done - Phase 1] Format JSON node path/value as JS `expect(...)` and `vars.set(...)`

crates/posterman-egui/src/
  js_tooltip.rs             # [Done - Phase 1] Hover API docs & directive hints (uses CodeEditorOutput::hovered_byte + LineGalleyCache::spans)
  js_snippets.rs            # [Done - Phase 1] Header Snippets menu, dynamic `# @name` hook stubs, `?` API Reference popover
  completion_popup.rs       # [Phase 3] Caret-anchored floating autocomplete UI + keyboard routing
  code_editor/
    mod.rs                  # [Phases 2–3] Expose caret_rect/changed, key-interception hooks, and line-marker config
    input.rs                # [Phases 2–3] Route Enter/Tab/Shift+Tab/Ctrl+/auto-pairs & completion popup key interception
    paint.rs                # [Phases 2–3] Matching bracket highlights & virtualized gutter/line diagnostic markers
    state.rs                # [Done - PR #44] Retained LineIndex, Selection, EditHistory, insert_snippet, jump_to
  app/
    editor_caches.rs        # [Phase 1 Done, Phase 3] Cached paired `.http` metadata + debounced diagnostics cache
    panels.rs               # [Phase 1 Done, Phase 3] Wire JS header controls, diagnostic pill, overlays & completion popup
    mod.rs                  # [Phase 1 Done, Phase 3] Own CompletionPopupState & paired `.http` re-run target
  response/
    json_view.rs            # [Done - Phase 1] "Copy as expect(...)" and "Copy as vars.set(...)" in JSON row context menu
```

---

## Phase 1: Discovery, Hints & Workflow Helpers — Completed ✅

Delivered in PR #43 (`aa3182c`) and migrated onto the retained `CodeEditor` in PR #44 (`f2d05bf`):

- **1.1 Scripting API & Snippet Catalog (`posterman-core/src/script/catalog.rs`):** Canonical `ApiDoc` / `ApiReceiver` / `SnippetTemplate` catalog covering all globals, `req`/`res`/`ctx`/`vars`/`crypto`/`base64`/`url`/`console`/`posterman` members, `expect(...)` matchers, directives (`// @timeout`, `// @memory`), starter recipes, dynamic `request_hook_stub(id)`, and drift-prevention tests against `highlight::js::is_js_posterman_global`.
- **1.2 Paired `.http` Metadata Cache (`posterman-egui/src/app/editor_caches.rs`):** `CachedPairedHttpMeta` keyed by `(tree_revision, sidecar_path)` caching `blocks`, deduplicated `request_ids`, and `file_var_names` (ready for Phase 3 `@var` shadowing diagnostics) via `fs_safe`.
- **1.3 JS Hover API Tooltips (`posterman-egui/src/js_tooltip.rs`):** Hover docs for directives, member expressions, globals, and `vars.get`/`vars.require` variable provenance (with secret masking), wired to `CodeEditorOutput::hovered_byte` and `LineGalleyCache::spans()`.
- **1.4 Header `Snippets` Menu & Quick API Reference Popover (`posterman-egui/src/js_snippets.rs`):** `+ Snippet` dropdown (with dynamic unhooked `# @name` stubs and categorized recipes) and filterable `?` API Reference popover, inserting as a single undoable edit via `CodeEditorState::insert_snippet`.
- **1.5 Paired `.http` Request Picker on `Re-run` (`posterman-egui/src/app/panels.rs`, `app/mod.rs`):** Split `Re-run` button + request picker dropdown when the paired `.http` has multiple blocks, backed by `start_paired_http_request(..., explicit_index)`.
- **1.6 Response JSON Tree → Script Bridge (`posterman-core/src/json_tree.rs`, `posterman-egui/src/response/json_view.rs`):** `js_property_access`, `format_js_expect`, `format_js_vars_set`, and `"Copy as expect(...)"` / `"Copy as vars.set(...)"` context-menu actions.

---

## Phase 2: Raw Editor Ergonomics

Build code-editor ergonomics directly into the retained `CodeEditor` (`posterman-core::code_editor` + `posterman-egui::code_editor`). Because `CodeEditor` owns its own `Selection` (UTF-8 byte offsets), `LineIndex`, `EditHistory`, and `handle_input`, every edit is natively undoable without fighting `egui::TextEdit`.

### 2.1 Core Text Transforms (`posterman-core/src/code_editor/ops.rs`, `brackets.rs`)

Extend `code_editor::ops` with byte-offset transforms operating directly on `(&mut EditorBuffer, &mut LineIndex, &mut Selection, &mut EditHistory, timestamp_ms)` via `apply_replace` (in-memory text is already `\n`-normalized, and `EditorBuffer::save` preserves CRLF/BOM):

- **Auto-indent on `Enter` (`ops::insert_newline_auto_indent`):**
  - Preserve leading whitespace of the current line.
  - Increase indent by 2 spaces when the trimmed prefix before the caret ends with `{`, `(`, or `[`.
  - **Smart brace split:** When the collapsed caret is strictly between `{` and `}` (or `(` and `)`, `[` and `]`), expand into 3 lines with the caret indented on the middle line and the closing delimiter aligned with the opening line.
  - Break undo coalescing (`history.break_group()`) just like `insert_newline`.
- **`Tab` / `Shift+Tab` indentation (2 spaces) (`ops::indent_selection`, `ops::outdent_selection`):**
  - Collapsed caret + `Tab`: insert spaces to the next 2-space tab stop (or 2 spaces, upgrading the current literal `"  "` insertion in `input.rs`).
  - Non-empty selection + `Tab`: prepend 2 spaces to every non-empty touched line and adjust `Selection` anchor/head bounds to keep the selection intact.
  - `Shift+Tab` (collapsed or multi-line): remove up to 2 leading spaces (or 1 leading `\t`) from each touched line and adjust `Selection` bounds.
- **`Ctrl+/` (`Cmd+/` on macOS) toggle line comments (`ops::toggle_line_comment`):**
  - Comment prefix by `SyntaxKind`: `// ` for `Js`, `# ` for `Http` and `Env`, no-op for `Plain`.
  - If all non-empty touched lines start with the comment prefix (after leading whitespace, tolerating bare `//` or `#` without trailing space), uncomment them; otherwise insert the prefix aligned to the minimum indentation of the touched non-empty lines.
  - Preserve selection/caret relative position cleanly and record as a single non-coalescing undo group.
- **Auto-close & overtype pairs (`ops::insert_pair_or_overtype`, `ops::backspace_pair`, JS mode only):**
  - Typing `(`, `{`, `[`, `"`, `'`, `` ` `` when followed by whitespace, newline, EOF, or a closing delimiter inserts the matching closer and places the caret inside.
  - Typing a closing delimiter (`)`, `}`, `]`, `"`, `'`, `` ` ``) when the byte immediately after the collapsed caret already matches it skips over instead of duplicating.
  - `Backspace` immediately between an empty pair (`()`, `{}`, `[]`, `""`, `''`, `` `` ``) deletes both characters in one edit.
  - Typing an opening delimiter with an active non-empty selection wraps the selection and keeps the inner text selected.
- **Matching bracket lookup (`posterman-core/src/code_editor/brackets.rs`):**
  - `find_matching_bracket(text: &str, cursor_byte: usize, spans: &[Span]) -> Option<(usize, usize)>`: inspects the byte immediately before or at `cursor_byte` for `()`, `{}`, `[]`, scanning for its match while skipping bytes inside `TokenKind::String` and `TokenKind::Comment` (reusing `LineGalleyCache::spans()`).

### 2.2 Integration in Retained `CodeEditor` (`posterman-egui/src/code_editor/input.rs`, `paint.rs`)

- **Direct key routing in `code_editor/input.rs`:**
  - `Key::Enter` (without `cmd`/`alt`) → `ops::insert_newline_auto_indent`.
  - `Key::Tab` (without `cmd`/`alt`) → `ops::outdent_selection` when `shift`, else `ops::indent_selection`.
  - `Key::Slash` with `cmd && !alt` → `ops::toggle_line_comment(..., syntax)`.
  - `Event::Text(ch)` for single-char pair delimiters when `syntax == SyntaxKind::Js` → `ops::insert_pair_or_overtype` (falling back to `ops::insert_text`).
  - `Key::Backspace` (without `word_mod`) when `syntax == SyntaxKind::Js` → try `ops::backspace_pair` before `ops::backspace`.
  - All mutations go through `apply_replace` + `state.record_internal_rev(buffer)`, so `Ctrl+Z` / `Ctrl+Shift+Z` undo/redo works natively via `EditHistory`.
- **Visual polish in `code_editor/paint.rs`:**
  - *Already done in PR #44:* Active-line subtle background highlight (including wrapped rows) and active gutter line-number emphasis.
  - *Add in Phase 2:* **Matching bracket highlight** — when `focused` and `selection.is_empty()` in `Js`/`Http`, call `find_matching_bracket(args.text, args.selection.head, cache.spans())`. For each matched bracket whose line is inside `args.visible_lines`, compute its glyph rect via `layout::byte_to_rect` (extended by glyph width / `metrics.char_width`) and paint a subtle tinted fill + 1 px border.

---

## Phase 3: Caret-Anchored Autocomplete & Live Diagnostics

### 3.1 Context-Aware Completion Engine (`posterman-core/src/script/complete.rs`)

Pure, fast (<1 ms) completion resolver driven by `(source: &str, cursor_byte: usize, spans: &[Span], context: CompletionContext)` — matching `CodeEditorState::selection.head` and `LineGalleyCache::spans()` directly with zero char↔byte conversion:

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
- **Output:** `CompletionList { replace_range: Range<usize>, items: Vec<CompletionItem> }` (byte offsets) where each `CompletionItem` carries `label`, `kind` (Function / Property / Snippet / RequestId / Variable / Header / Matcher / Directive), `detail` (short signature), `doc`, `insert_text`, and `cursor_byte_offset`.

### 3.2 Floating Caret-Anchored Completion Popup (`posterman-egui/src/completion_popup.rs`, `code_editor/mod.rs`, `input.rs`)

- **Retained `CodeEditor` plumbing:**
  - Expose `CodeEditorOutput::caret_rect` and `CodeEditorOutput::changed` unconditionally (currently `#[cfg(test)]` in `code_editor/mod.rs`).
  - Add a lightweight key-interception hook (or `KeyIntercept` mask on `CodeEditorConfig` / pre-input check before `handle_input`) so an active completion popup cleanly consumes `Up`, `Down`, `Tab`, `Enter`, `Escape`, and `Ctrl+Space` without the editor also inserting a newline/tab or moving the caret.
- **State (`CompletionPopupState` owned by `PostermanApp`):**
  - `active: bool`, `buffer_path`, `trigger_revision: u64`, `selected_index: usize`, `items: Vec<CompletionItem>`, `replace_range: Range<usize>`, `dismissed_at_byte: Option<usize>`.
- **Triggering:**
  - Auto-open after an edit (`output.changed`) when typing `.`, typing inside `request("` / `vars.get("` / `req.setHeader("`, typing `// @`, or after typing ≥ 2 identifier characters in JS mode.
  - Manual open anytime via `Ctrl+Space`.
  - Auto-dismiss on `Escape`, focus loss, clicking outside, moving caret out of `replace_range`, or when `items` becomes empty.
- **Keyboard routing & acceptance:**
  - `Down` / `Up`: cycle selection (wrapping).
  - `Tab` or `Enter`: accept selected item via `editor_state.insert_snippet(buffer, replace_range, &item.insert_text, Selection::collapsed(new_caret), now_ms)` (single undo group!), then close popup.
  - `Escape`: close popup and record `dismissed_at_byte` so it doesn't immediately reopen until the user types again.
- **Positioning & rendering:**
  - Anchor an `egui::Area` (`egui::Order::Foreground`, `interactable(true)`) directly below `output.caret_rect` (already in screen coordinates!), flipping above if near the bottom of the viewport and clamping horizontally within the window rect.
  - Render compact list (max ~8 visible rows in a scrollable frame) with kind badge, monospace label, muted signature detail, and a small footer description strip for the highlighted item.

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

### 3.4 Inline Diagnostic Markers & Runtime Error Highlight (`posterman-egui/src/code_editor/paint.rs`, `code_editor/mod.rs`, `app/panels.rs`)

- **Virtualized gutter & row rendering:**
  - Add `line_markers: &'a [EditorLineMarker]` (`{ line: usize (0-based), severity, message }`) to `CodeEditorConfig` / `PaintArgs` (or render via `PaintOverlayFn` + gutter marker pass in `paint_editor`).
  - Merge live `ScriptDiagnostic` items with the latest runtime error/failed-test locations from `self.session.response.script_report` (when `report.script_path == buffer.path()` and buffer hasn't diverged, or clearly labeled as *"Last run"*).
  - For markers inside `args.visible_lines`, paint a subtle red/amber background wash across `metrics.line_top(line)`..`+ line_height(line)` and a small colored indicator dot/bar in the gutter.
  - Hovering the gutter indicator or a flagged line shows the diagnostic message(s) in a tooltip (reusing `output.hovered_byte` / `line_index.byte_to_line` + pointer gutter check).
- **Editor header summary pill:**
  - Show a compact clickable `N errors` / `N warnings` pill in the `.http.js` header when diagnostics are non-empty; clicking cycles/jumps to the next diagnostic line via `pending_raw_jump` → `CodeEditorState::jump_to(..., ScrollRequest::Center)`.

---

## Testing & Verification Plan

All tests live in inline `#[cfg(test)]` modules (no `tests/` directories) and run headlessly.

### Unit tests (`posterman-core`)
- `script::catalog::tests` *(Done — Phase 1)*: catalog completeness vs `highlight::js::is_js_posterman_global`, snippet expansion with LF/CRLF and indentation, safe ID quoting.
- `json_tree::tests` *(Done — Phase 1)*: JS property path escaping, `format_js_expect`, `format_js_vars_set`.
- `code_editor::ops::tests` & `code_editor::brackets::tests` *(Phase 2)*: auto-indent on `{`/`(`/`, smart brace split, `Tab` / `Shift+Tab` single & multi-line, `Ctrl+/` comment/uncomment for JS/HTTP/Env/Plain, auto-close / overtype / pair-backspace / selection-wrap, bracket matching skipping strings and comments, UTF-8 / emoji / `LineIndex` sync / `EditHistory` undo-redo / BOM+CRLF save preservation.
- `script::complete::tests` *(Phase 3)*: global & member completions, `expect(...).not.` chain, parameter aliasing (`beforeEach((r, c) => r.)`), string-context completions (`request("`, `vars.get("`, `req.setHeader("`, `toBeType("`), comment directive completions, secret-value non-leakage.
- `script::diagnostics::tests` *(Phase 3)*: directive errors & range warnings, `async` hook detection, duplicate hook / request ID detection, unmatched `# @name` warning, `@var` shadowing warning, and (`#[cfg(feature = "scripting")]`) compile-only syntax error reporting + proof that top-level side effects (e.g., infinite loop or `throw` inside top-level code) are **never executed**.

### Headless UI tests (`posterman-egui`, `egui_kittest::Harness`)
Extend `crates/posterman-egui/src/app/ui_tests/code_editor.rs` and `scripts.rs`:
- *(Done — Phase 1)* JS hover tooltips, `Snippets` menu & unhooked `# @name` stubs, `?` API Reference popover, `Re-run` request picker, JSON tree copy-as-script actions, undoable snippet insertion.
- *(Phase 2)* Retained `CodeEditor` `Enter` auto-indent & brace split, `Tab`/`Shift+Tab` single & multi-line, `Ctrl+/` toggle comment, auto-pair/overtype/backspace, and `Ctrl+Z` / `Ctrl+Shift+Z` undo/redo.
- *(Phase 3)* Typing `req.` opens caret-anchored completion popup, `Down` + `Enter` inserts member as a single undoable edit, `Escape` dismisses; typing a JS syntax error or unmatched `request("typo", ...)` displays header diagnostic pill and jumps on click.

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

1. **PR / Checkpoint 1 (Phase 1) — Done ✅ (`aa3182c`, `#43`):** `catalog.rs` + JS hover tooltips + `Snippets` & `?` popovers + paired `.http` `Re-run` picker + JSON tree copy-as-script helpers.
2. **Prerequisite Rework — Done ✅ (`f2d05bf`, `#44`):** Retained virtualized `CodeEditor` replacing Raw-mode `egui::TextEdit` (with `LineIndex`, `Selection`, `EditHistory`, `LineGalleyCache`, `PaintOverlayFn`, and active-line/gutter highlight).
3. **PR / Checkpoint 2 (Phase 2 — Next):** Extend `code_editor::ops` + `code_editor::brackets` + `code_editor/input.rs` & `paint.rs` for auto-indent, `Tab`/`Shift+Tab`, `Ctrl+/`, auto-pairs, and matching bracket highlights.
4. **PR / Checkpoint 3 (Phase 3):** `complete.rs` + floating caret-anchored completion popup + `diagnostics.rs` + virtualized inline diagnostic markers & header pill.
