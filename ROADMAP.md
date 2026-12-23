# Posterman Roadmap

Tracking completed post-Milestone 7 enhancements and planned features for Posterman.

All work preserves Posterman's core guarantees:
- Plain-text `.http` and `.env` files as the single source of truth
- Zero hidden `.posterman` workspace state (and zero secrets persisted to disk)
- Lossless line endings/BOMs and atomic saves
- Clean `posterman-core` / `posterman-egui` separation

> **Legend:** `- [x]` Implemented · `- [ ]` Planned
> Core Milestones 1–7 (syntax-highlighted editor, HTTP execution, layered environments, fuzzy file finder, safe explorer operations, OpenAPI 3.0/3.1 import, and initial Request Cards) are complete and documented in [`README.md`](README.md).

---

## Request Cards

- [x] **Inline title rename**: rename a request's `###` heading inline from Cards view.
- [x] **Structured request editor**: HTTP method selector, variable-highlighted URL field, structured key-value headers table (add/edit/remove), and JSON-highlighted body editor synced directly back to the plain-text `.http` block.
- [x] **Pinned requests**: pin frequently used request cards across `.http` files into a collapsible `PINNED` section in the Explorer sidebar.
- [ ] **Card block management**: duplicate a request block, delete a block (with undo/confirmation), and drag-and-drop or keyboard-reorder blocks within a `.http` file.
- [ ] **Interactive query parameter helpers**: clickable toggles to uncomment or comment optional `# ?param=value` / `# &param=value` lines (especially useful for OpenAPI-imported files), plus a structured query-parameter key-value editor synced directly back to the plain-text block.
- [ ] **Keyboard card navigation**: move between request cards (`↑`/`↓` or `j`/`k` when not editing), expand/collapse with `Enter`/`Space`, and jump directly to a request via fuzzy search.
- [ ] **Send All in Cards view**: run every request card in a `.http` file sequentially from the Cards header (matching Raw mode's `Send All` stop-on-error and assertion semantics).

---

## Request, Scripting & Protocol Features

- [x] **Request chaining / response capture (V1)**: file-scoped `# @name` response references (`{{[file.http#]req.response.body.<path>}}`, headers, status, raw body) backed by a bounded in-memory response cache and toolbar popover.
- [ ] **Request chaining / response capture (V2)**: auto-running missing dependency requests on demand and richer JSONPath filters.
- [x] **JavaScript scripting (pre-request & post-response hooks)**: sandboxed QuickJS-NG (`rquickjs`) `<file>.http.js` sidecars with top-level `beforeEach`/`afterEach`/`onError`/`request` hooks, `test()`/`expect()` assertions, literal session variable overlay (`vars`), `Session (N)` popover, workspace trust + revocation in user-local `state.json`, immediate **Cancel**, and in-place re-run from `.http.js`.
- [ ] **Scripting V2 (deferred)**: `req.mock`, `# @script` path overrides, workspace-level shared hooks/helper includes, opt-in `vars.persist`, and killable child-process isolation.
- [ ] **cURL import & export**: paste a `curl` command to append a formatted `.http` request block, and copy any request (with or without resolved variables) as a `curl` command.
- [ ] **Authentication helpers**: first-class ergonomic workflows for Bearer tokens, Basic auth, API keys, and OAuth2 token inspection while keeping credentials strictly in gitignored `env/*.env` files or explicit OS env (`{{$env.NAME}}`).
- [x] **Multipart & binary request bodies**: support `multipart/form-data` file uploads (`< ./file.bin`), template file includes (`<@ ./template.json`), and binary payload references with workspace-containment safety checks, syntax highlighting, and OpenAPI import templates.
- [ ] **Configurable HTTP options**: per-request or session toggles for following redirects, custom timeouts, proxy support, and TLS certificate options.

---

## Response & Inspection

- [x] **Foldable JSON tree & inline filtering**: collapsible JSON tree viewer with syntax highlighting, word-wrap toggle, right-click copy value/path, and an inline filter bar for JSON keys/values and response headers.
- [x] **Per-request response panel cache**: the response panel follows the active request (active card in Cards view, block under the cursor in Raw view) and keeps each request's last response in memory for the session. Cleared on workspace/environment switch and never persisted to disk.
- [x] **Additional HTTP response formats & renderers**: pretty-printing, folding/tree inspection, and syntax highlighting for non-JSON HTTP response formats—including **XML**, **HTML**, **YAML**, **CSV/tabular**, and **Server-Sent Events (SSE)**—plus inline preview for image responses (`image/png`, `image/jpeg`, `image/webp`, `image/svg+xml`).
- [ ] **Response search & advanced filtering**: keyboard-triggered find-in-response (`Ctrl+F`) with next/previous match navigation across all formats (including raw/plain text), plus JSONPath / jq-style query filtering on JSON responses.
- [ ] **Per-session response history & diff**: browse recent request/response pairs from the current session (in-memory only, never persisted to disk) and diff two responses side by side.
- [ ] **Save response body to file**: export raw response bytes (JSON, XML, CSV, PDF, images) safely to a chosen path.

---

## OpenAPI & Workspace Workflows

- [x] **Explorer file & folder workflows**: inline file filtering, folder create/rename/delete, collapse/expand all folders, and gitignore-aware tree browsing.
- [ ] **OpenAPI sync / re-import diff**: re-import an updated OpenAPI 3.0/3.1 spec with a preview of added, changed, or removed endpoints instead of requiring empty destination paths.
- [ ] **Import from URL**: optionally fetch a remote OpenAPI specification URL directly in the import dialog.
- [x] **Workspace-wide request search**: extend `Ctrl+P` to fuzzy-search `###` request names, `# @name` identifiers, HTTP methods, and raw URLs across all `.http` files in the workspace alongside files.
- [ ] **Export collection**: generate an OpenAPI summary or portable archive from a workspace folder.

---

## Editor, UX & Tooling

- [x] **Layout & navigation shell**: branded main menu toolbar, collapsible sidebar (`Ctrl+B`), horizontal/vertical split layouts, and light/dark theme toggle.
- [ ] **In-editor find & replace (`Ctrl+F` / `Ctrl+H`)**: search within Raw view or jump directly to matching lines/cards.
- [x] **Variable inspection on hover & Variables Inspector**: hover any `{{variable}}` or `{{$env.NAME}}` placeholder—or open the toolbar **Variables** popover—to inspect the winning layer (`Session`, `File @var`, `env/*.env`), overridden layers, and resolved values while keeping secret-named values masked.
- [ ] **Undo/redo across card edits**: unified per-file undo stack that works seamlessly across `Cards` and `Raw` views.
- [x] **UI preference persistence**: persist theme, split direction, sidebar visibility, and default `Cards`/`Raw` mode in user-local `state.json`.
- [x] **Raw mode per-request gutter play & Send All**: clickable play icon in the Raw editor gutter on each request line for one-click sending without moving the cursor, plus sequential `Send All` execution in the Raw header (stopping on transport/script errors or failed `expect()` assertions, while continuing on 4xx/5xx responses without failed assertions).
- [ ] **CLI runner (`posterman-cli`)**: run `.http` requests or entire files headlessly from CI/terminal using the shared `posterman-core` crate, with exit codes and optional response assertions.
