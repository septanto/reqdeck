# Future Roadmap

Planned features and improvements for Posterman beyond Milestones 1–7. All future work keeps Posterman's core guarantees intact: plain-text `.http` and `.env` files as the single source of truth, zero hidden `.posterman` workspace state, lossless line endings/BOMs, atomic saves, and clean `posterman-core` / `posterman-egui` separation.

---

## Request Cards (V2)

Follow-up enhancements to the collapsible request cards introduced in Milestone 7:

- **Inline card management**: rename a request's `###` title inline, duplicate a request block, delete a block (with undo/confirmation), and drag-and-drop or keyboard-reorder blocks within a `.http` file.
- **Interactive query/header helpers**: clickable toggles to uncomment or comment optional `# ?param=value` / `# &param=value` lines (especially useful for OpenAPI-imported files), plus optional structured key-value editors synced directly back to the plain-text block.
- **Keyboard card navigation**: move between request cards (`↑`/`↓` or `j`/`k` when not editing), expand/collapse with `Enter`/`Space`, and jump directly to a request via fuzzy search.

## Request & Protocol Features

- **cURL import & export**: paste a `curl` command to append a formatted `.http` request block, and copy any request (with or without resolved variables) as a `curl` command.
- **Request chaining / response capture (V2)**: file-scoped `# @name` response references (`{{[file.http#]req.response.body.<path>}}`, headers, status, raw body) are implemented; optional follow-ups include auto-running missing dependency requests on demand and richer JSONPath filters.
- **Authentication helpers**: first-class ergonomic workflows for Bearer tokens, Basic auth, API keys, and OAuth2 token inspection while keeping credentials strictly in `.env.local` or process env.
- **Multipart & binary request bodies**: support `multipart/form-data` file uploads (`< ./file.bin`) and binary payload references with workspace-containment safety checks.
- **Configurable HTTP options**: per-request or session toggles for following redirects, custom timeouts, proxy support, and TLS certificate options.

## Response & Inspection

- **Response search & filtering**: find-in-response (`Ctrl+F`) with match navigation, plus JSONPath / jq-style filtering on JSON responses.
- **Per-session response history**: browse recent request/response pairs from the current session (in-memory only, never persisted to disk) and diff two responses side by side.
- **Additional response renderers**: syntax highlighting for XML/HTML/YAML responses, and inline preview for image responses (`image/png`, `image/jpeg`, `image/webp`).
- **Save response body to file**: export raw response bytes (JSON, CSV, PDF, images) safely to a chosen path.

## OpenAPI & Workspace Workflows

- **OpenAPI sync / re-import diff**: re-import an updated OpenAPI 3.0/3.1 spec with a preview of added, changed, or removed endpoints instead of requiring empty destination paths.
- **Import from URL**: optionally fetch a remote OpenAPI specification URL directly in the import dialog.
- **Workspace-wide request search**: extend `Ctrl+P` (or add a dedicated command) to fuzzy-search `###` request names and URLs across all `.http` files in the workspace.
- **Export collection**: generate an OpenAPI summary or portable archive from a workspace folder.

## Editor & UX Polish

- **In-editor find & replace (`Ctrl+F` / `Ctrl+H`)**: search within Raw view or jump directly to matching lines/cards.
- **Variable inspection on hover**: hover any `{{variable}}` placeholder to preview which layer provides it (`file`, `env/*.env`, `.env.local`, or `process`) while masking secret values from `.env.local`.
- **Undo/redo across card edits**: unified per-file undo stack that works seamlessly across `Cards` and `Raw` views.
- **CLI runner (`posterman-cli`)**: run `.http` requests or entire files headlessly from CI/terminal using the shared `posterman-core` crate, with exit codes and optional response assertions.
