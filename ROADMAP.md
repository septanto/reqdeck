# ReqDeck Roadmap

## Request Cards

- [x] **Inline title rename**: rename a request's `###` heading inline from Cards view.
- [x] **Structured request editor**: HTTP method selector, variable-highlighted URL field, structured key-value headers table (add/edit/remove), and JSON-highlighted body editor synced directly back to the plain-text `.http` block.
- [x] **Pinned requests**: pin frequently used request cards across `.http` files into a collapsible `PINNED` section in the Explorer sidebar.
- [ ] **Card block management**: duplicate a request block, delete a block (with undo/confirmation), and drag-and-drop or keyboard-reorder blocks within a `.http` file.
- [ ] **Interactive query parameter helpers**: clickable toggles to uncomment or comment optional `# ?param=value` / `# &param=value` lines (especially useful for OpenAPI-imported files), plus a structured query-parameter key-value editor synced directly back to the plain-text block.
- [x] **Request navigation**: step through a file's requests with `Alt+↑` / `Alt+↓` or the toolbar arrows, and jump to one from the request picker, in both Cards and Raw views.
- [ ] **Keyboard card expansion**: expand/collapse the active request card with `Enter`/`Space` when not editing.
- [ ] **Send All in Cards view**: run every request card in a `.http` file sequentially from the Cards header (matching Raw mode's `Send All` stop-on-error and assertion semantics).

---

## Request, Scripting & Protocol Features

- [x] **Request chaining / response capture (V1)**: file-scoped `# @name` response references (`{{[file.http#]req.response.body.<path>}}`, headers, status, raw body) backed by a bounded in-memory response cache and toolbar popover.
- [ ] **Request chaining / response capture (V2)**: auto-running missing dependency requests on demand and richer JSONPath filters.
- [x] **JavaScript scripting (pre-request & post-response hooks)**: sandboxed QuickJS-NG (`rquickjs`) `<file>.http.js` sidecars with top-level `beforeEach`/`afterEach`/`onError`/`request` hooks, `test()`/`expect()` assertions, literal session variable overlay (`vars`), `Session (N)` popover, workspace trust + revocation in user-local `state.json`, immediate **Cancel**, and in-place re-run from `.http.js`.
- [x] **Scripts in Cards view**: edit each request's `before` and `after` hooks in its card, next to the results of the last run, with starters, an Insert menu, and completion. The `.http.js` file stays the source of truth, and changing `# @name` in a card also updates the script.
- [ ] **Scripting V2 (deferred)**: `req.mock`, `# @script` path overrides, workspace-level shared hooks/helper includes, opt-in `vars.persist`, and killable child-process isolation.
- [ ] **Built-in dynamic variables**: standard generated placeholders (`{{$guid}}`, `{{$timestamp}}`, `{{$isoTimestamp}}`, `{{$randomInt min max}}`) evaluated at send time without requiring a `.http.js` sidecar.
- [x] **cURL import & export**: paste a `curl` command to append a formatted `.http` request block, and copy any request (with or without resolved variables) as a `curl` command.
- [ ] **Authentication helpers**: first-class ergonomic workflows for Bearer tokens, Basic auth, API keys, and OAuth2 token inspection while keeping credentials strictly in gitignored `env/*.env` files or explicit OS env (`{{$env.NAME}}`).
- [x] **Multipart & binary request bodies**: support `multipart/form-data` file uploads (`< ./file.bin`), template file includes (`<@ ./template.json`), and binary payload references with workspace-containment safety checks, syntax highlighting, and OpenAPI import templates.
- [ ] **Configurable HTTP options**: per-request or session toggles for following redirects, custom timeouts, proxy support, and TLS certificate options.
- [ ] **In-memory session Cookie Jar**: opt-in session-scoped cookie handling with a toolbar popover to inspect and clear cookies—strictly in memory, cleared on workspace/environment switch, and never persisted to disk.
- [ ] **GraphQL support**: `.http`-compatible GraphQL requests (`X-REQUEST-TYPE: GraphQL` / `GRAPHQL <url>` with query + JSON variables payload wrapping), GraphQL syntax highlighting, split Query/Variables editing in Cards view, and optional on-demand in-memory schema introspection for autocomplete and schema browsing.
- [ ] **WebSocket support**: plain-text `WEBSOCKET ws://...` / `wss://...` definitions with upgrade headers and optional saved message payloads, backed by an interactive live session panel (connect/disconnect, text/JSON/binary frames with `{{var}}` interpolation, scrollable `↑ Sent` / `↓ Received` log with timestamps, search, and JSON tree inspection).
- [ ] **gRPC support (longer-term)**: plain-text `GRPC grpc://...` / `grpcs://...` requests powered by server reflection or workspace `.proto` files without hidden workspace metadata.

---

## Response & Inspection

- [x] **Foldable JSON tree & inline filtering**: collapsible JSON tree viewer with syntax highlighting, word-wrap toggle, right-click copy value/path, and an inline filter bar for JSON keys/values and response headers.
- [x] **Per-request response panel cache**: the response panel follows the active request (active card in Cards view, block under the cursor in Raw view) and keeps each request's last response in memory for the session. Cleared on workspace/environment switch and never persisted to disk.
- [x] **Additional HTTP response formats & renderers**: pretty-printing, folding/tree inspection, and syntax highlighting for non-JSON HTTP response formats—including **XML**, **HTML**, **YAML**, **CSV/tabular**, and **Server-Sent Events (SSE)**—plus inline preview for image responses (`image/png`, `image/jpeg`, `image/webp`, `image/svg+xml`).
- [ ] **Live streaming SSE viewer**: incremental real-time rendering for `text/event-stream` responses with live event arrival and immediate Cancel/Disconnect instead of buffering until EOF.
- [ ] **Response search & advanced filtering**: keyboard-triggered find-in-response (`Ctrl+F`) with next/previous match navigation across all formats (including raw/plain text), plus JSONPath / jq-style query filtering on JSON responses.
- [ ] **Response timing & transport metadata**: display HTTP version (`HTTP/1.1` / `HTTP/2`), wire size, redirect chain (when redirects are enabled), and phase timing breakdown (DNS, TCP, TLS, TTFB, download) in the response header or a detail popover.
- [ ] **Test & Send All run summary**: compact summary view for `Send All` runs showing per-request status, elapsed time, and `test()`/`expect()` pass/fail counts with click-to-jump to failed requests.
- [ ] **Per-session response history & diff**: browse recent request/response pairs from the current session (in-memory only, never persisted to disk) and diff two responses side by side.
- [ ] **Save response body to file**: export raw response bytes (JSON, XML, CSV, PDF, images) safely to a chosen path.

---

## Import, Export & Workspace Workflows

- [x] **Explorer file & folder workflows**: search-first header, inline file filtering, file-type filters, file actions menu, inline environment activation, folder create/rename/delete, collapse/expand all folders, and gitignore-aware tree browsing.
- [x] **Import Postman Collection**: import Postman Collection v2.1 JSON into nested workspace folders and `.http` files (methods, headers, query params, bodies, and `{{var}}` placeholders), with optional Postman Environment JSON import into `env/<name>.env` (blanking secret-named values by default) and commented `<file>.http.js` script stubs.
- [ ] **OpenAPI sync / re-import diff**: re-import an updated OpenAPI 3.0/3.1 spec with a preview of added, changed, or removed endpoints instead of requiring empty destination paths.
- [ ] **Import from URL**: optionally fetch a remote OpenAPI specification URL directly in the import dialog.
- [x] **Workspace-wide request search**: extend `Ctrl+P` to fuzzy-search `###` request names, `# @name` identifiers, HTTP methods, and raw URLs across all `.http` files in the workspace alongside files.
- [ ] **Missing-variable scaffolding (`env/example.env`)**: scan workspace `.http` files for referenced `{{vars}}` and generate or update a git-safe template `.env` with empty values for teammates.
- [ ] **Export collection**: generate an OpenAPI summary or portable archive from a workspace folder.

---

## Editor, UX & Tooling

- [x] **Layout & navigation shell**: branded main menu toolbar, collapsible sidebar (`Ctrl+B`), horizontal/vertical split layouts, and light/dark theme toggle.
- [x] **Virtualized Raw code editor & language intelligence**: custom virtualized Raw editor with per-line layout caching, `.http` and `.http.js` autocomplete, live diagnostics, snippets, hover hints, and Syntax/JS quick-reference popups.
- [x] **Font customization**: bundled UI/monospace fonts and a font preferences dialog persisted in user-local `state.json`.
- [ ] **In-editor find & replace (`Ctrl+F` / `Ctrl+H`)**: search within Raw view or jump directly to matching lines/cards.
- [x] **Variable inspection on hover & Variables Inspector**: hover any `{{variable}}` or `{{$env.NAME}}` placeholder—or open the toolbar **Variables** popover—to inspect the winning layer (`Session`, `File @var`, `env/*.env`), overridden layers, and resolved values while keeping secret-named values masked.
- [ ] **Undo/redo across card edits**: unified per-file undo stack that works seamlessly across `Cards` and `Raw` views.
- [x] **UI preference persistence**: persist theme, split direction, sidebar visibility, and default `Cards`/`Raw` mode in user-local `state.json`.
- [x] **Raw mode per-request gutter play & Send All**: clickable play icon in the Raw editor gutter on each request line for one-click sending without moving the cursor, plus sequential `Send All` execution in the Raw header (stopping on transport/script errors or failed `expect()` assertions, while continuing on 4xx/5xx responses without failed assertions).
- [ ] **Pin request from Raw editor**: pin/unpin request blocks directly from the Raw editor gutter (alongside the play button) or via command/shortcut on the block under the cursor, and jump directly to the block's line when clicking a pin in Raw mode.
- [ ] **Open-file tabs or Back/Forward history (`Alt+←` / `Alt+→`)**: quick switching between recently visited `.http`, `<file>.http.js`, and `env/*.env` files without leaving the editor flow.
- [ ] **External file change detection & reload banner**: detect when the active file has changed on disk (e.g. after `git checkout` or an external editor save) and offer `Reload` or `Keep local` instead of only surfacing a conflict on save.
- [ ] **Format `.http` file**: one-click/shortcut normalization of spacing, headers, and JSON bodies using `reqdeck-core`'s formatter while preserving comments, BOMs, and line endings.
- [x] **CLI runner (`reqdeck-cli`)**: run `.http` requests, chained sequences (`--name`/`--index`), or entire files headlessly from CI, terminal, or AI agents using the shared `reqdeck-core` runner, with text/`--json` output, `--max-body`, secret masking, and CI exit codes.
