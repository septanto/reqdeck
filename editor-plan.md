# Plan: Retained Code Editor Widget (`egui::Painter` + Per-Line `Galley` Cache)

Replace `egui::TextEdit` in Posterman's full-file Raw editor with a retained-mode, virtualized code editor widget built directly on `egui::Painter` and a per-line `Arc<egui::Galley>` cache.

This eliminates `egui::TextEdit`'s core bottlenecks (whole-buffer relayout per keystroke, hidden `TextEditState` fighting, $O(n)$ char-indexed mutations, and gutter/scroll sync quirks) while keeping `egui` as the application shell, keeping `posterman-core` UI-agnostic, and unlocking clean foundations for `Ctrl+F`/`Ctrl+H`, unified `Cards` ↔ `Raw` undo/redo, bracket matching, caret-anchored autocomplete, and live diagnostic squiggles (`PLAN.md` Phases 2 & 3).

---

## Guiding Constraints & Invariants

All changes preserve Posterman's invariants (`AGENTS.md`):

1. **Core / UI separation:** Pure document/cursor/selection/undo/line-index logic lives in `posterman-core` with zero `egui`/`eframe` dependencies. `posterman-egui` owns only viewport layout, per-line `Galley` caching, painting, and `egui` input/IME/clipboard routing.
2. **Feature-gate safety:** `posterman-core` continues compiling and passing tests **without** `--features scripting`.
3. **Lossless, atomic I/O:** `EditorBuffer` remains the single source of truth for file text, UTF-8 BOM, line-ending preservation (`\n`/`\r\n`/mixed), revision tracking, and dirty state. (Internally `EditorBuffer` normalizes to `\n` in memory and reconstructs original endings on save.)
4. **Scoped migration (hybrid):**
   - **Full-file Raw view** (`app/panels.rs`) and **Cards raw-fallback editor** (`cards/mod.rs`) move to the new retained `CodeEditor`.
   - **Small form inputs** (URL bar, header key/value, query params, finder, filter bars, inline rename) stay on `egui::TextEdit` (`show_variable_singleline` / `show_slice`), where `TextEdit` is already fast and sufficient.
   - Multiline Cards body editors (`cards/structured.rs`) stay on `show_slice` initially and can opt into `CodeEditor` later if needed.
5. **Viewport-bounded frame cost:** Never shape, wrap, or paint off-screen lines. Idle frames perform zero allocations and zero relayouts.
6. **Backend-swappable layout seam:** Keep per-line shaping/hit-testing/painting behind a small internal `LineRenderer` seam so `egui::Galley` is the default backend, while leaving room to swap in `cosmic-text` later without rewriting editing, selection, undo, or input handling.

---

## Architecture Overview

```text
crates/posterman-core/src/
  code_editor/
    mod.rs              # Public re-exports
    line_index.rs       # Line-start byte table (Vec<usize>), O(log L) byte<->(line, col), UTF-8 char/grapheme helpers
    selection.rs        # Byte-offset Caret/Selection (anchor, head), word boundaries, line/word/doc movement
    history.rs          # Coalesced Undo/Redo stack (Insert/Delete/Replace ops + pre/post selection)
    ops.rs              # Pure text edits (insert, backspace, delete, delete_word, newline, Tab/Shift+Tab, toggle comment)
  editor.rs             # EditorBuffer: add byte-range edit helpers + revision sync hooks
  highlight/            # Existing lexers (http, env, js, plain) -> slice spans per line in O(log S)

crates/posterman-egui/src/
  code_editor/
    mod.rs              # CodeEditor::show(...) entry point, CodeEditorOutput, CodeEditorConfig
    state.rs            # Retained CodeEditorState (selection, preferred_x, history, scroll, IME preedit, blink timer)
    galley_cache.rs     # Per-line Arc<egui::Galley> LRU/viewport cache + wrapped row-height Fenwick/prefix sums
    layout.rs           # Viewport math, gutter width, wrapped & unwrapped line metrics, hit-testing (pos <-> byte)
    input.rs            # Keyboard, pointer (click/double/triple/drag), clipboard, scroll-to-caret, Event::Ime
    paint.rs            # Painter pass: active line, selection rects, gutter, visible line galleys, caret, IME underline, overlays
  editor.rs             # Keep show_slice / show_variable_singleline; delegate show / show_with_tooltip to code_editor
  variable_tooltip.rs   # Accept hovered byte offset directly (in addition to legacy galley helper for Cards)
  js_tooltip.rs         # Accept hovered byte offset directly
  app/
    panels.rs           # Wire CodeEditorState, pending_raw_jump (byte/line), focus, snippet insertion
    modals.rs           # Transfer CodeEditorState across file renames instead of TextEditState
    ui_tests/
      code_editor.rs    # Dedicated headless egui_kittest suite for the retained editor
```

---

## Key Design Decisions

### 1. Text Storage: `EditorBuffer` + `LineIndex` (No External Rope Initially)

- Posterman enforces an **8 MiB** cap on editable text files (`fs_safe::MAX_TEXT_FILE_BYTES`).
- Keeping `EditorBuffer`'s `String` paired with a `LineIndex` (`Vec<usize>` of line-start byte offsets, updated incrementally on edits or rebuilt on external `set_text`) avoids dual-buffer synchronization bugs and zero-copy interop with existing parsers (`http::parse`, `highlight::*`, `env::*`).
- **Why this is fast enough:** Even on a 2–8 MiB file, `String::replace_range` takes <0.5 ms, and only the ~40–60 visible lines are shaped/painted. If profiling ever shows `String::replace_range` lagging on multi-megabyte files, `ropey::Rope` can be introduced behind `EditorBuffer` later without changing the widget API.

### 2. Byte Offsets Everywhere (UTF-8 Safe)

- All internal positions (`anchor`, `head`, `hovered_byte`, highlight `Span.range`, jump targets) are **UTF-8 byte offsets** guaranteed to lie on `char` boundaries (snapped to grapheme/char boundaries on movement).
- Eliminates `egui::TextEdit`'s $O(n)$ `char_index` scans.
- Compatibility helpers (`char_index_to_byte`, `byte_to_char_index`) bridge existing `Workspace::cursor_index` / `ExpandSnippet` callers until those migrate to byte offsets.

### 3. Syntax Highlighting & Per-Line `Galley` Cache

- **Lexing:** Run the existing full-file lexer (`http`, `env`, `js`, `plain`) **once per `(buffer_rev, known_rev, responses_rev)`** to produce a sorted `Vec<Span>` (already fast—microseconds to low milliseconds—and preserves multi-line context like JS block comments, template literals, and `.http` request bodies).
- **Per-line slicing:** When shaping line `i` (`line_byte_start..line_byte_end`), binary-search `spans` for the first span intersecting the line and build a single-line `LayoutJob` (`wrap.max_width = wrap_width.unwrap_or(f32::INFINITY)`).
- **Cache key:** Each cached line entry stores:
  - `line_hash` (or `(buffer_rev, line_index)` + line text slice check / content hash so inserting a line shifts indices without re-shaping unchanged lines!),
  - `Arc<egui::Galley>`,
  - `visual_height: f32`, `visual_rows: usize`, `max_width: f32`.
- **Global invalidation:** Clear the line galley cache when `font_id`, `font_revision`, `pixels_per_point`, `dark_mode`, `wrap_width` (quantized to whole points), `known_rev`, or `responses_rev` changes.
- **Bounded memory:** Evict entries far outside the viewport (e.g. keep up to 512–1,024 cached lines) so scrolling through a 100k-line file stays $O(1)$ in memory.

### 4. Unwrapped vs Word-Wrapped Virtual Scrolling

- **Unwrapped mode (`word_wrap = false`):**
  - Every logical line has constant height `line_height`.
  - Total content height = `line_count * line_height`.
  - Visible line range is $O(1)$ arithmetic: `[floor(scroll_y / line_height) .. ceil((scroll_y + viewport_h) / line_height)]`.
  - Horizontal scroll width tracks `max_observed_line_width` (or an $O(L)$ max-byte-length estimate refined as lines are shaped) so the horizontal scrollbar stays smooth without shaping off-screen lines.
- **Word-wrapped mode (`word_wrap = true`):**
  - Maintain a per-line height table (`Vec<f32>`) initialized with an $O(1)$ monospace width estimate (`ceil(line_chars / cols_per_row) * line_height`), refined to exact `galley.size().y` whenever a line is shaped, with prefix sums (or a small Fenwick/chunked-sum array) for $O(\log L)$ `y -> line_index` and `line_index -> y` lookups.
  - When scrolling upward and a newly measured line differs from its estimate, adjust `scroll_offset.y` by the delta so the viewport never jumps visually.

### 5. Retained State & Unified Undo/Redo

`CodeEditorState` (keyed per open file path in `PostermanApp`, cleared on workspace switch and transferred on file rename):
- `selection: Selection` (`anchor: usize`, `head: usize`)
- `preferred_x: Option<f32>` (preserved across consecutive `Up`/`Down`/`PageUp`/`PageDown`)
- `history: EditHistory` (bounded undo/redo stack with time + kind coalescing: consecutive typing merges into one undo group; cursor jumps, newlines, pastes, and programmatic edits break the group)
- `ime_preedit: Option<ImePreedit>` (composition string + range rendered with an underline at the caret)
- `scroll_to_caret: Option<egui::Align>` (set on keystroke/navigation/jump; cleared once applied)
- `last_edit_time: f64` (for smooth caret blink without waking idle frames unnecessarily)
- `last_buffer_rev: u64` (detects external mutations—e.g. Cards edits, file reload, snippet insertion—and clamps selection + records undo boundary)

### 6. Output Contract (`CodeEditorOutput`)

Designed so existing consumers (`panels.rs`, `variable_tooltip.rs`, `js_tooltip.rs`, future `completion_popup.rs`, and `Ctrl+F`) get exact coordinates cleanly:
- `response: egui::Response` (focus, click, drag, changed)
- `changed: bool`
- `selection: Selection` (byte offsets)
- `caret_line: usize` (0-based logical line)
- `caret_rect: egui::Rect` (screen-space rect of primary caret—directly anchors future autocomplete popups and IME candidate windows!)
- `hovered_byte: Option<usize>` (computed directly from the single visible line under the pointer in $O(1)$)
- `hovered_rect: Option<egui::Rect>`

---

## Phased Implementation Plan

### Phase 1: Core Text Engine (`crates/posterman-core/src/code_editor/`)

Build and thoroughly unit-test all UI-agnostic editing logic before touching `posterman-egui`.

- [x] `line_index.rs`:
  - `LineIndex::from_text(&str)` with `line_count()`, `line_byte_range(line)`, `line_content_range(line)` (excluding `\n`), `byte_to_line_col(byte)`, `line_col_to_byte(line, col)`.
  - Incremental `apply_edit(range, replacement_len, new_text)` + fallback full rebuild on `set_text`.
- [x] `selection.rs`:
  - `Selection { anchor, head }` with `is_empty()`, `range()`, `collapsed(pos)`, `clamp(len)`.
  - Navigation primitives: left/right (char boundary), word left/right (identifier/punctuation/whitespace classes), home/end (smart Home: toggle first non-whitespace vs column 0), doc start/end, select-all, word-at-byte (double-click), line-at-byte (triple-click).
- [x] `history.rs`:
  - `EditHistory` with `EditOp { range, removed, inserted, before_sel, after_sel }`, coalescing window (e.g. 500 ms for contiguous single-char inserts/deletes), bounded memory/entry cap (e.g. 500 entries / 4 MiB), `undo()`, `redo()`.
- [x] `ops.rs`:
  - Pure mutation helpers operating on `EditorBuffer` + `Selection` + `EditHistory`: `insert_text`, `backspace`, `delete_forward`, `delete_word_backward`, `delete_word_forward`, `delete_line`, `insert_newline`, `paste`, `cut`, `replace_range` (for snippets/Cards).
- [x] **Unit tests:** ASCII, multi-byte UTF-8 (accented chars, CJK, emoji), empty buffer, trailing newline vs no trailing newline, undo/redo coalescing, word boundaries, `EditorBuffer` dirty/revision/CRLF preservation.

### Phase 2: Read-Only Virtualized Painter + Per-Line `Galley` Cache (`crates/posterman-egui/src/code_editor/`)

Get rendering, scrolling, gutter, and hover hit-testing rock-solid before wiring text mutations.

- [x] `galley_cache.rs`:
  - Per-line `Arc<egui::Galley>` cache keyed by line content hash + style/font/wrap/highlight revisions, with bounded eviction.
  - Line-level `LayoutJob` builder slicing spans from `HighlightCache`'s `Vec<Span>` via binary search.
- [x] `layout.rs`:
  - Unwrapped ($O(1)$) and wrapped (chunked prefix-sum height table) line-to-Y and Y-to-line mapping.
  - Gutter width calculation (`digits * glyph_width + padding`).
  - `pos_to_byte(pos)` and `byte_to_rect(byte)` using only the target line's cached `Galley`.
- [x] `paint.rs`:
  - Active-line highlight, selection rectangles (single-line and multi-line), gutter background + line numbers (only logical line starts when wrapped), visible line galleys, focus border, caret, and optional overlay hook (ready for future search highlights, bracket highlights, and diagnostic squiggles).
- [x] **Unit tests:** Unwrapped vs wrapped row heights, cache hit/miss counts, resizing wrap width without re-lexing, 10,000-line virtual rendering only shapes visible lines, accurate `pos_to_byte` on multi-byte UTF-8.

### Phase 3: Full Input, Selection, Clipboard, IME & Scrolling (`input.rs` + `state.rs`)

Wire complete interactive editing so the widget reaches full feature parity with (and surpasses) `egui::TextEdit`.

- [x] **Focus & keyboard routing:**
  - `Event::Text`, `Key::Enter`, `Key::Backspace`, `Key::Delete`, `Key::Tab` (insert spaces / indent), arrows + `Shift` (extend selection) + `Ctrl`/`Alt`/`Cmd` (word/line/doc jumps), `Home`/`End`, `PageUp`/`PageDown`, `Ctrl+A`, `Ctrl+Z`, `Ctrl+Y` / `Ctrl+Shift+Z`, `Ctrl+C`, `Ctrl+X`, `Event::Paste`.
  - Respect macOS vs Linux/Windows modifier conventions (`egui::Modifiers::command` vs `mac_cmd` / `alt`).
- [x] **Pointer interactions:**
  - Single-click places caret (`Shift+Click` extends selection), click-and-drag selects text (with auto-scroll when dragging near top/bottom viewport edges), double-click selects word, triple-click selects logical line.
- [x] **IME support:**
  - Emit `egui::OutputCommand::IMEAllowed(true)` and `egui::OutputCommand::IMECursorArea(caret_rect)` while focused (via `egui 0.38`'s `output.ime = Some(IMEOutput { .. })`).
  - Handle `Event::Ime(Enabled | Preedit | Commit | Disabled)` with visible underlined preedit rendering at the caret.
- [x] **Scroll-to-caret & programmatic jumps:**
  - Keep caret in view on typing/navigation without fighting manual scrollbar/wheel scrolling.
  - Expose `state.jump_to(byte_offset, select_end, align)` for `Ctrl+P` request jumps, snippet insertion, and future `Ctrl+F`.
- [x] **Caret blink:**
  - Smooth cursor blink while focused and idle (`request_repaint_after` at blink interval—no continuous 60 FPS spin!).

### Phase 4: Integration & Cutover in `posterman-egui`

Swap the Raw editor cleanly while keeping all existing UX working.

- [ ] Wire `CodeEditor` into `editor::show` and `editor::show_with_tooltip` (used by `app/panels.rs` Raw view and `cards/mod.rs` raw fallback).
- [ ] Update `variable_tooltip.rs` and `js_tooltip.rs` to consume `output.hovered_byte` directly (eliminating full-galley `row_byte_starts` scans in Raw mode).
- [ ] Update `app/panels.rs`:
  - Hold `CodeEditorState` per file (or active buffer) instead of loading/storing `egui::text_edit::TextEditState`.
  - Migrate `pending_raw_jump` and JS snippet insertion to `CodeEditorState` (with clean undo group + exact cursor/placeholder selection).
  - Keep `cursor_index` / active request block tracking in sync with `output.caret_line` / `output.selection`.
- [ ] Update `app/modals.rs` file rename path to preserve `CodeEditorState` across renames.
- [ ] Verify all existing `egui_kittest` tests pass without regression (`cards`, `explorer`, `modals`, `pins`, `response`, `scripts`).

### Phase 5: Hardening, Performance Verification & Follow-Ups

- [ ] Add dedicated headless `egui_kittest` suite (`crates/posterman-egui/src/app/ui_tests/code_editor.rs`):
  - Typing, selection, word/line navigation, copy/cut/paste, undo/redo coalescing.
  - Word-wrap toggle + viewport resize stability.
  - Snippet insertion + cursor placement + undo of snippet.
  - Hover tooltips (`{{var}}` and JS API docs) in both unwrapped and wrapped modes.
  - Large-file test (e.g. 20,000 lines): verify only visible lines are shaped per frame and typing on line 10,000 doesn't shape off-screen lines.
  - IME preedit + commit flow.
- [ ] Run full CI verification sequence (`AGENTS.md`):
  - `cargo fmt --check`
  - `cargo check -p posterman-core --locked`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
  - `cargo build --locked --release`
- [ ] **Follow-ups enabled cleanly after merge:**
  - `PLAN.md` Phase 2: auto-indent, `Tab`/`Shift+Tab` block indent, `Ctrl+/` toggle comment, bracket matching, active-line polish.
  - `PLAN.md` Phase 3: caret-anchored `completion_popup.rs` (anchored to `output.caret_rect`), live diagnostic squiggles via `paint.rs` overlay hook.
  - `ROADMAP.md`: In-editor `Ctrl+F` / `Ctrl+H` find & replace, and unified `Cards` ↔ `Raw` undo/redo using `EditHistory`.

---

## Risks & Edge Cases to Watch

| Risk | Mitigation |
|---|---|
| **Word-wrap scroll jump** when scrolling up into unmeasured lines | Estimate height from monospace column count; when measuring a line above the viewport top, shift `scroll_offset.y` by `measured - estimated` |
| **External edits desyncing selection/history** (e.g. Cards edits, reload from disk, snippet insert) | Compare `buffer.revision()` against `state.last_buffer_rev` at frame start; clamp selection to UTF-8 char boundaries and break undo coalescing |
| **Shortcut conflicts** with global app shortcuts (`Ctrl+S`, `Ctrl+B`, `Ctrl+P`, `Ctrl+Enter`, `Ctrl+F`) | Only consume editor-owned keys when focused; let app-level shortcuts pass through untouched |
| **Linux Wayland/X11 IME & clipboard quirks** | Handle `Event::Ime` defensively (cancel preedit on focus loss or pointer click); use `ctx.copy_text(...)` / `Event::Paste` just like `egui` |
| **High-DPI / font zoom changes** | Include `pixels_per_point().to_bits()` and `fonts::revision(ctx)` in galley cache invalidation key |
| **Idle CPU/GPU burn** | Never call `ctx.request_repaint()` unconditionally; only schedule `request_repaint_after(0.5s)` for caret blink while focused |
