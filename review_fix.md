# Posterman Codebase Review — Next Fixes & Refactoring Plan

> **Status:** Concrete correctness bugs (Phase 1) are fixed on `bugfix/review-fixes`.  
> This document tracks the remaining performance, UI/UX, and architectural improvements to tackle before implementing new features from `ROADMAP.md`.

---

## Phase 2 — Performance & Per-Frame Efficiency

### Core Runtime & Data Structures
- [ ] **Reuse `reqwest::blocking::Client` instead of rebuilding per request**
  - **Where:** `crates/posterman-core/src/http.rs` (`execute_inner`)
  - **Problem:** Constructs a brand-new `Client` (spawning an internal Tokio runtime, loading TLS root certificates, and dropping connection pools) on every single HTTP request.
  - **Fix:** Reuse a shared `OnceLock<Client>` (or an `HttpClient` struct with configurable options for `ROADMAP.md`). `reqwest` disables cookie storage by default, so connection reuse preserves Posterman's no-cookie guarantee while enabling keep-alive and HTTP/2.
- [ ] **Eliminate double JSON parsing & per-frame `serde_json::to_string` in `JsonTree`**
  - **Where:** `crates/posterman-core/src/response.rs` (`pretty_json_limited`), `crates/posterman-core/src/json_tree.rs` (`JsonTree::parse`, `JsonNode::scalar_display`, `quoted_key`, `mark_matches`), `crates/posterman-egui/src/response.rs`
  - **Problem:** Response JSON is parsed once on the HTTP worker to pretty-print and parsed a second time on the UI thread into `JsonTree` (borrowing `&Value` and cloning every key/string). Visible rows re-run `serde_json::to_string` every frame, and `mark_matches` allocates lowercased `String`s for every node on every filter keystroke.
  - **Fix:** Move owned `serde_json::Value` into `build_node` (or parse once into `JsonTree` / share via `Arc`), precompute or lazily cache display strings, and use a zero-allocation ASCII case-insensitive substring check in `mark_matches`.
- [ ] **Share one expansion cache across fields in `Variables::resolve_request_inner`**
  - **Where:** `crates/posterman-core/src/env.rs` (`resolve_request_inner`), `crates/posterman-core/src/response_ref.rs` (`extract`)
  - **Problem:** Allocates a fresh `Values::new()` per header/URL/body field, repeatedly re-expanding `@var` values and re-parsing the same cached JSON response body.
  - **Fix:** Reuse one `Values` cache (and optionally a per-request parsed JSON cache) across the entire `resolve_request_inner` call.
- [ ] **Avoid reading `state.json` 3 times during startup**
  - **Where:** `crates/posterman-core/src/state.rs` (`with_storage_path`, `open_workspace`, `flush`)
  - **Problem:** `with_storage_path` loads and discards `workspaces`, then `open_workspace` reads `state.json` again, then `flush()` reads it a third time before writing.
  - **Fix:** Retain or pass the loaded `DiskState` across startup/workspace-open or merge cleanly without redundant reads.
- [ ] **Fix `O(N²)` tree building & redundant sorting in Explorer/Finder/OpenAPI**
  - **Where:** `crates/posterman-core/src/explorer.rs` (`scan`, `insert`, `file_paths`, `directory_paths`), `crates/posterman-core/src/finder.rs` (`rebuild`, `set_query`), `crates/posterman-core/src/openapi/resolve.rs` (`warn`)
  - **Fix:** Build the explorer tree with a `HashMap<PathBuf, Vec<Entry>>` in `O(N)`, accumulate `file_paths`/`directory_paths` into `&mut Vec<PathBuf>` and sort once at the end, reuse `SkimMatcherV2` across keystrokes (skipping rebuild when `query.trim()` is unchanged), and deduplicate resolver warnings with a `HashSet`.

### egui Immediate-Mode Hot Path
- [ ] **Add monotonic revision counters to stop per-frame reparsing & `BTreeSet` cloning**
  - **Where:** `crates/posterman-core/src/editor.rs` (`EditorBuffer`), `crates/posterman-core/src/workspace.rs`, `crates/posterman-core/src/response_ref.rs` (`ResponseCache`), `crates/posterman-egui/src/app.rs`, `crates/posterman-egui/src/editor.rs`
  - **Problem:** Every frame:
    - `app.rs` clones `env_names: BTreeSet<String>` (50–150+ strings) and allocates a fresh `cached_keys: BTreeSet<(PathBuf, String)>`.
    - `app.rs` runs `parser::parse_document(&buffer.text)` (and `state.reconcile_file`) every frame even when the buffer has not changed.
    - `editor::known_variables` clones `layers` *again* and re-scans `env::file_variables` over the entire file every frame.
    - `EditorBuffer::is_dirty()` compares `text != saved_text` 4 times per frame.
  - **Fix:** Add `u64` revision counters on `EditorBuffer`, `Workspace` (`env_names`), and `ResponseCache`, cache the parsed `Document` and merged `known_variables` per revision, and cache `is_dirty` (or evaluate once per frame).
- [ ] **Cache `Arc<egui::Galley>` in `HighlightCache` and add caching to `show_variable_singleline`**
  - **Where:** `crates/posterman-egui/src/editor.rs` (`show_slice`, `show_variable_singleline`)
  - **Problem:** `show_slice` calls `fonts.layout_job(cache.job.clone())` on every frame even on a cache hit, cloning and reshaping the full file. `show_variable_singleline` has no cache at all and re-lexes/shapes every URL and header value every frame.
  - **Fix:** Cache `Arc<egui::Galley>` keyed on `(revision, dark, font, pixels_per_point, env_rev, cache_rev)`, binary-search `output.galley.rows` against `clip_rect.y_range()` for line numbers, and cache single-line layouts per field.
- [ ] **Virtualize / cache heavy scroll & tree panels**
  - **Where:**
    - `crates/posterman-egui/src/cards.rs` (`CardViewState::show`, `block_matches_filter`, `block_char_offset`, `show_headers_table`): avoid per-frame `String` cloning of bodies/URLs/headers and O(file_len) `chars().count()` scans while typing; cull off-screen cards in large OpenAPI-imported files; evict stale block caches.
    - `crates/posterman-egui/src/explorer.rs` (`show_panel`, `show_entries`): cache `directory_paths` and `filter_tree` results instead of deep-cloning the workspace tree at 60fps; virtualize rows.
    - `crates/posterman-egui/src/response.rs` (`show_raw_body_card`, `show_headers_card`, `show_json_row`, `compute_wrapped_prefix_y`): virtualize multi-MB raw response bodies by line instead of passing the entire string to one `egui::Label`; stop cloning `response.headers` every frame; compute `row_display_text` lazily inside `widget_info(|| ...)` instead of eagerly per row; debounce or incrementally compute wrapped JSON heights during split-pane drag resize.
- [ ] **Reduce hot-path text shaping & font-lookup allocations**
  - **Where:** `crates/posterman-egui/src/icons.rs` (`family`, `rich`, `font`), `crates/posterman-egui/src/theme.rs` (`truncate_end`, custom toolbar/chip/segmented widgets)
  - **Fix:** Cache the `FontFamily::Name(Arc<str>)` once via `OnceLock` instead of allocating on every icon; binary-search or use egui's built-in ellipsis truncation instead of char-by-char `truncate_end`; lay out text once per custom widget instead of calling `text_size()` and `galley()` back-to-back.
- [ ] **Debounce / offload OpenAPI import parsing & plan regeneration**
  - **Where:** `crates/posterman-egui/src/import_dialog.rs` (`load_from_path`, `recompute_plan`, `show`)
  - **Problem:** Parses specs synchronously on the UI thread and regenerates all `.http` files + filesystem collision checks on every keystroke in `target_folder` / `env_path`; clones `ImportPlan` instead of `.take()`.
  - **Fix:** Separate lightweight path/collision revalidation from full `.http` rendering (or debounce), move `.take()` on import submit, and clean up orphaned `rfd` picker threads on cancel.

---

## Phase 3 — UI/UX Polish & Consistency

- [ ] **Surface validation feedback instead of silently reverting card drafts**
  - **Where:** `crates/posterman-egui/src/cards.rs` (`show_structured_card_body`, `show_headers_table`)
  - **Problem:** Entering an invalid URL (with spaces) or header name (with `:` or `#`) shows no error and silently discards edits on `lost_focus()`. Deleting one header clears *all* unsaved header drafts in that card; typing only a value in the pending header row leaves a ghost row with no warning; only a single `pending_edit: Option<PendingEdit>` slot exists per frame.
  - **Fix:** Display subtle inline validation states/tooltips for invalid drafts, remove only the deleted header's draft entry (shifting indices cleanly), and collect mutations into `Vec<PendingEdit>`.
- [ ] **Fix racy double-click-to-rename & header click dead zones**
  - **Where:** `crates/posterman-egui/src/cards.rs` (card & preamble headers), `crates/posterman-egui/src/pins.rs`
  - **Problem:** Quickly expanding and collapsing a card triggers inline rename because a 450ms timer treats any second header click as rename. Multi-widget headers have `7px` non-clickable gaps despite full-row hover highlights.
  - **Fix:** Require double-click specifically on the title label (or explicit rename button/context menu) rather than anywhere on the header, and handle full-row click/context-menu interaction on a unified background rect.
- [ ] **Replace `ui.rect_contains_pointer` with `response.hovered()`**
  - **Where:** `crates/posterman-egui/src/cards.rs`, `pins.rs`, `response.rs`
  - **Problem:** Hover highlights bleed through open modals, dropdowns, and context menus.
- [ ] **Don't wipe previous response or reset tab/raw view on local errors / re-runs**
  - **Where:** `crates/posterman-egui/src/app.rs` (`start_request`), `crates/posterman-core/src/response.rs` (`ResponseState::begin`)
  - **Problem:** `response.begin()` runs before `prepare_request()` succeeds and resets `tab` and `raw` to defaults—so a typo/missing variable wipes the previous response, and re-running a request while inspecting Headers or Raw snaps back to Pretty Body.
  - **Fix:** Preserve `tab` and `raw` across sends, and decide whether pre-send validation errors should leave the previous response intact (showing the error in a non-destructive banner) or only transition once preparation succeeds.
- [ ] **Persist basic UI preferences in `StateStore`**
  - **Where:** `crates/posterman-core/src/state.rs`, `crates/posterman-egui/src/app.rs`
  - **Problem:** `dark` theme, `split` direction, `sidebar_open`, and `Cards`/`Raw` mode reset to defaults on every launch.
- [ ] **Separate Body vs. Headers filter queries in `ResponseView`**
  - **Where:** `crates/posterman-egui/src/response.rs`
  - **Problem:** Filtering JSON keys then switching to the Headers tab keeps the JSON filter applied to headers.
- [ ] **Layout, popover, and accessibility polish**
  - **Toolbar overflow at 720px min width** (`toolbar.rs`, `main.rs`): gracefully shrink/collapse spacing or hide non-essential labels when `Cached (N)` + environment + workspace chip are all visible.
  - **Sending spinner width jank** (`cards.rs`): match the spinner placeholder size to the `Send` button width so `Pin` doesn't jump horizontally.
  - **Explorer hover truncation jump** (`explorer.rs`): keep folder text reserve stable instead of shifting from `6px` to `24px` on hover; give the inline `+` button proper `WidgetInfo`.
  - **Response filter badge & wrapped header divider** (`response.rs`): measure match badge width dynamically instead of hardcoded `64.0`, and span the vertical column divider across the full wrapped row height.
  - **`Cached (N)` popover** (`app.rs`): anchor under the toolbar button (dismiss on outside click) instead of a floating draggable `egui::Window`.
  - **Keyboard focus rings & widget roles** (`theme.rs`, `explorer.rs`, `pins.rs`, `response.rs`): paint focus outlines when `response.has_focus()` and use `WidgetType::Button` on clickable pills/chips (`workspace_chip`, `clickable_pill`, `compact_method_pill`, `fixed_badge`).
  - **Consistent modal headers & shortcut hints** (`file_dialog.rs`, `finder.rs`, `import_dialog.rs`, `toolbar.rs`): unify modal title styling and adapt shortcut hints (`Ctrl` vs `Cmd` / `Modifiers::COMMAND`).

---

## Phase 4 — Structural Refactoring & Simplification (Pre-`ROADMAP.md`)

### Break Up UI God Files & Deduplicate Widgets
- [ ] **Split `crates/posterman-egui/src/cards.rs` (~2,265 lines, 0 unit tests)**
  - Break into `cards/mod.rs` (state/lifecycle), `cards/header.rs` (card header + inline rename), `cards/structured.rs` (URL/method/headers/body), and `cards/preamble.rs`.
  - Replace positional `usize` block keys with stable runtime block IDs (or centralized remap helpers) to unlock `ROADMAP.md` card duplicate/delete/reorder and keyboard navigation.
- [ ] **Split `crates/posterman-egui/src/theme.rs` (~1,826 lines)**
  - Break into `theme/palette.rs` (merge with `crates/posterman-egui/src/highlight.rs`'s separate hardcoded palette), `theme/frames.rs`, `theme/widgets.rs` (collapse the 4 icon-button and 2 badge/dropdown variants into parameterized helpers), and `theme/format.rs`.
- [ ] **Split `crates/posterman-egui/src/response.rs` (~1,760 lines)**
  - Break into `response/mod.rs`, `response/json_view.rs`, `response/headers.rs`, and `response/raw.rs`.
  - Scope all widget/scroll `Id`s by an instance ID and introduce a body-renderer enum (`JsonTree`, `HighlightedCode`, `Image`, `Hex`, `Plain`) to unblock `ROADMAP.md` response history/diff, search, and additional renderers.
- [ ] **Simplify `crates/posterman-egui/src/app.rs` (~1,714 lines; `show()` is ~750 lines)**
  - Replace the 5 separate modal fields (`finder`, `file_dialog`, `import_dialog`, `open_path`, `close_failed`) with an `ActiveModal` enum.
  - Extract a single `open_file(&mut self, path: &Path)` helper (currently duplicated across Explorer, Finder, and OpenAPI import).
  - Clear `sending_block` / `pending_raw_jump` on file/dir delete and update `in_flight.file_path` on rename.
  - Use `buffer.syntax_kind() == SyntaxKind::Http` consistently instead of inline `.extension()` checks.
- [ ] **Eliminate exact UI duplicates & misplaced structs**
  - Delete duplicate `file_icon()` in `crates/posterman-egui/src/explorer.rs` (exact copy of `theme::file_icon`).
  - Extract shared `inline_filter_bar`, `kv_table` (used in `cards.rs` and `response.rs`), `empty_state`, and modal frame boilerplate.
  - Use `theme::paint_sidebar_row_bg` in `pins.rs` instead of re-implementing it manually.
  - Move `crates/posterman-core/src/file_dialog.rs` into `posterman-egui` (pure UI modal state currently double-wrapped via `Deref`), and move `json_tree::format_bytes` out of `json_tree.rs`.

### Unify Core Abstractions (Unlocks `ROADMAP.md`)
- [ ] **Unify the 4 `.http` parsers into a single span-annotated `Document` + `TextEdit` patch API**
  - **Where:** `crates/posterman-core/src/parser.rs`, `env.rs`, `highlight.rs`
  - **Goal:** Store layout spans (`method_range`, `url_range`, `query_continuations`, commented `# ?param` lines, `headers`, `body_separator`, `body_bytes`, block `@var` declarations) directly on `RequestBlock` / `Document`, removing `analyze_block_layout` and per-frame `editable_request_body` reparsing.
  - Return `TextEdit { range: Range<usize>, replacement: String }` from block mutators to directly enable **unified undo/redo across Cards & Raw** (`ROADMAP.md`), and share a canonical `Request` → `.http` serializer across `parser::append_request`, `openapi/render.rs`, and future **cURL import/export**.
- [ ] **Track variable layer provenance in `crates/posterman-core/src/env.rs`**
  - Store `enum VarLayer { File, Environment(PathBuf), Local, Process }` alongside each variable instead of flattening to `BTreeMap<String, String>`.
  - Directly unlocks **hover variable inspection with `.env.local` secret masking** and **cURL export with/without resolved secrets**, and eliminates `known_names()`'s full-value allocations.
  - Also retain `Vec<Span>` in `HighlightCache` for hover hit-testing.
- [ ] **Extract a shared internal `fs_safe` / `workspace_path` module in `posterman-core`**
  - Consolidate component/symlink checks (currently 3 copies in `file_ops.rs`), Windows reserved device name checks (`file_ops.rs` + `openapi/render.rs`), POSIX relative path formatting (`response_ref.rs` + `state.rs` + `file_ops.rs`), bounded 8 MiB UTF-8 reads (`env.rs` + `openapi/resolve.rs` + `editor.rs` + `state.rs`), and atomic `NamedTempFile` writes (`editor.rs` + `state.rs`).
  - Directly serves future **multipart `< ./file.bin` uploads** and **save response body to file**.
- [ ] **Simplify `state.rs` with `serde` derive & trim dead public APIs**
  - Replace ~125 lines of manual `serde_json::Map` marshalling in `crates/posterman-core/src/state.rs` with `#[derive(Serialize, Deserialize)]`.
  - Remove unused public functions (`openapi::resolve::Resolver::resolve_with_stack`, `JsonNode::child_count`, `StateStore::load_default`, `StateStore::is_pinned`, and test-only pub wrappers where unnecessary).
  - Generalize `crates/posterman-core/src/finder.rs` over searchable items to prepare for **workspace-wide `###` request search**.
  - Decouple request preparation from `EditorBuffer` autosave to prepare for **`posterman-cli`**.

---

## Remaining Minor Core Edge Cases & Tooling

- [ ] **Highlighting edge cases (`crates/posterman-core/src/highlight.rs`)**:
  - Bare URL lines (`https://example.test HTTP/1.1`) currently highlight URL as `Method` and `HTTP/1.1` as `Url`.
  - Empty `# @name` directive does not emit a `MissingVariable` error span.
  - Line-by-line JSON highlighting misses `"key"\n:` and treats non-ASCII UTF-8 bytes as keyword delimiters.
  - A single incomplete `@foo` line in a `.http` file makes `env::file_variables` fail for the whole file, dropping all file variables from highlighting while typing.
- [ ] **`file_ops.rs` cross-platform & batch validation gaps (`crates/posterman-core/src/file_ops.rs`)**:
  - `validate_new_batch` does not detect file-vs-parent-directory prefix conflicts (e.g. `a/b` and `a/b/c.http`), allowing `write_new_batch` to fail mid-batch with partial files on disk.
  - `rename_noclobber` on Windows uses `hard_link` + `remove_file` (fails on FAT32/exFAT/network shares) instead of `MoveFileExW(..., 0)`; `rename_dir_noclobber` fails unconditionally on macOS instead of using `renameatx_np(..., RENAME_EXCL)`.
  - Error messages in `check_new_file_with_parents` / `ensure_parents_safe` leak absolute workspace paths instead of relative paths.
- [ ] **BOM, CRLF, and case-sensitivity consistency**:
  - Strip leading UTF-8 BOM consistently in `parser::parse_document`, `env::file_variables`, and `highlight` (important for direct/CLI callers).
  - Use `detect_eol` in `parser::replace_block_body`, `replace_preamble`, `append_request`, and `rename_block` instead of hardcoding `\n`, and avoid doubled line numbers (`"Line 1: Invalid header on line 6..."`).
  - Use `eq_ignore_ascii_case` consistently for `.git`/`.posterman` in `explorer::scan` and `.env` in `env::discover` / `workspace.rs`.
- [ ] **OpenAPI edge cases (`crates/posterman-core/src/openapi/`)**:
  - Pass visited `$ref` stack cleanly through chained `$ref`s in `schema.rs` and preserve OpenAPI 3.1 `default`/`example` siblings alongside `$ref`.
  - Inspect all branches of `allOf` in `parameter_schema_example`, avoid duplicating query/cookie params when security schemes share a parameter name, and handle fallback `security` alternatives beyond `security.first()`.
- [ ] **`StateStore::reconcile_file` duplicate index guard (`crates/posterman-core/src/state.rs`)**:
  - Ensure an unmatched/deleted pin cannot keep an index that a relocated pin moves onto, and skip setting `pins_dirty = true` on no-op `on_file_renamed`/`on_dir_renamed` (`old == new`).
- [ ] **`json_tree.rs` bare-key guard**:
  - Reject `{`/`}` in `is_bare_json_path_key` so keys containing braces are quoted cleanly in `json_path`.
- [ ] **CI workflow (`.github/workflows/build.yml`)**:
  - Add `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings` to CI, and reconcile whether `windows-latest` MSVC should be re-enabled or README updated.
