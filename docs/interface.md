# The interface

Posterman has four areas: a **toolbar** across the top, the **Explorer**
sidebar on the left, the **editor** in the middle, and the **response pane** on
the right or bottom. A **status bar** at the bottom reports what just happened.

```
┌──────────────────────────────────────────────────────────────────────────┐
│ Posterman ⌄ │ ▤  Find…  Save │ Env: dev ▾  Session (2)  [Send] │ </> ☀  path ▾ │
├───────────────┬───────────────────────────────┬──────────────────────────┤
│ PINNED        │  users.http   [Cards | Raw]   │ Response                 │
│ Explorer      │  ┌─────────────────────────┐  │ Body | Headers | Scripts │
│  auth/        │  │ GET  Get user       Send │  │ 200 OK · 132 ms · 1.2 KB │
│  users.http   │  └─────────────────────────┘  │ { ... }                  │
├───────────────┴───────────────────────────────┴──────────────────────────┤
│ ● Response received                                                       │
└──────────────────────────────────────────────────────────────────────────┘
```

## Toolbar

Left to right:

| Control | What it does |
|---|---|
| **Posterman ⌄** (main menu) | Workspace: **Open folder…** (Ctrl+O), **Open path…**, **Import…** (OpenAPI), **Run scripts** (on/off), **Revoke script trust**. File: **Save** (Ctrl+S), **Find…** (Ctrl+P). View: **Show/Hide sidebar** (Ctrl+B), **Vertical/Horizontal split**, **Light/Dark theme**. |
| **Sidebar toggle** | Show or hide the Explorer (Ctrl+B). |
| **Find…** | Fuzzy file finder (Ctrl+P). |
| **Save** | Save the current file (Ctrl+S). Highlighted when there are unsaved changes. |
| **Environment pill** | Choose an `env/*.env` file, or **None**. Tooltip shows the variable precedence order. |
| **Session (N)** | Appears when there are cached `# @name` responses or script variables. Inspect, reveal, remove, or **Clear all**. |
| **Send** | Save and send the active request (Ctrl+Enter). |
| **`</>` Scripts** | Turn `.http.js` sidecar scripts on or off for the whole workspace. |
| **Theme toggle** | Switch between dark and light mode. |
| **Workspace chip** (right) | Shows the open folder. Menu: **Copy path**, **Revoke script trust**, **Open folder…**, **Open path…**. |

## Explorer sidebar

The Explorer lists the text files in your workspace.

- **Respects `.gitignore`** — even outside a Git repository — and always hides
  `.git` and `.posterman`. Symlinks are never followed.
- **Filter files…** narrows the tree by name; **Expand all folders** /
  **Collapse all folders** and **Refresh** sit in the sidebar header.
- **+ New file** / **New folder…** create items. Right-click a folder for
  **New file here…**, **New folder here…**, **Rename…**, **Delete…**;
  right-click a file for **Open**, **Rename…**, **Delete…**.
- **PINNED** section (top): requests you pinned from any `.http` file. Click one
  to save the current buffer and jump straight to that request. Right-click a
  pin to **Move up**, **Move down**, or **Unpin**. The section is hidden when
  empty.
- A dot next to a file name means unsaved changes.

File operations are deliberately conservative: nothing is ever overwritten,
paths must stay inside the workspace, and deletes are permanent (see
[Files & safety](files-and-safety.md)).

## Editor

`.http` files open in **Cards** view by default; other files always open in
**Raw**. The editor header offers:

| Control | What it does |
|---|---|
| **Cards / Raw** | Toggle between collapsible per-request cards and full-file plain text. |
| **`<file>.http.js` pill** or **+ Script** | Open the paired script, or create one pre-filled with your `# @name` IDs. |
| **Re-run `<request>`** | When editing a `.http.js`, save it and re-run the paired request in place. |
| **Send** | Save and send the active card (Cards) or the block under the cursor (Raw). |

### Cards view

- Files with two or more `###` blocks open **collapsed** as an endpoint
  overview: method badge, request name, URL preview, a parse-error badge if
  something is wrong, and an inline **Send** button that works even while
  collapsed.
- Single-request files open expanded. Empty files (or files with only a
  preamble) show the raw editor immediately, so you can start typing.
- Leading comments and `@var = value` lines appear in a collapsible
  **File variables** / **File header** card at the top.
- The card action bar has a quick **Filter requests…** box (matches name,
  method, or URL), **Expand all** / **Collapse all**, and **+ Request**.
- Inside an expanded card you get a **structured editor**: method dropdown, URL
  field, a key/value headers table (**+ Header**, remove button per row), and a
  body editor (**+ Body**). Every change is written straight back into the
  plain-text `.http` block — the file stays a normal `.http` file.
- **Double-click a card title** to rename it; the `###` heading is updated.
- The pin icon pins/unpins the request. A `@name` badge shows when a response
  is cached for that named request.

### Raw view

Raw is a normal text editor with line numbers and syntax highlighting for
separators, methods, URLs, header names, comments, `@var` declarations, and
`{{placeholders}}`. Lines never soft-wrap, so a line number always means the
same source line and **Ctrl+Enter** sends exactly the block the cursor is in.
Editing here and in Cards view edits the same buffer — nothing is lost when you
switch.

## Response pane

The header shows the HTTP status, elapsed time, and body size, plus tabs:

- **Body** — the rendered response (see [Reading responses](responses.md)).
  A **format pill** shows what was detected; **Raw** switches to the exact
  received text; **Copy** copies whatever is currently displayed.
- **Headers (N)** — response headers, with their own filter box.
- **Scripts** — hook timings, `test()` pass/fail badges, warnings, logs, and
  clickable `file:line` error badges (only relevant with a sidecar script).

Other controls: the magnifier **filter** (with a live match count), **word
wrap** toggle, **Expand/Collapse all** for trees and markup, the
**Horizontal / Vertical split** toggle, and **Cancel** while a request is in
flight.

The response pane follows the request you are looking at — the active card in
Cards view, or the block under the cursor in Raw view — and keeps the last
response for each request in memory for the session.

## Keyboard shortcuts

On macOS the primary modifier is **Cmd** instead of **Ctrl**; Posterman shows
the right label for your platform.

| Shortcut | Action |
|---|---|
| **Ctrl+Enter** | Save and send the active request (or re-run from a `.http.js`) |
| **Ctrl+S** | Save the current file |
| **Ctrl+O** | Open a workspace folder |
| **Ctrl+P** | Open/close the fuzzy file finder |
| **Ctrl+B** | Show/hide the Explorer sidebar |
| **↑ / ↓**, **Enter** | Move through and open finder results |
| **Esc** | Close the finder or a dialog |
| **Ctrl+C** | Copy the selected text in the JSON tree (or use the right-click menu) |

## Finder (Ctrl+P)

Search is case-insensitive and fuzzy and matches the whole workspace-relative
path. It lists the same gitignore-aware files as the Explorer, shows at most
200 ranked results, and rescans each time it opens. **Enter** or a click opens
the file (saving your current buffer first); **Esc**, **Cancel**, or **Ctrl+P**
closes it without saving or discarding anything.

## Status bar

The status bar shows the outcome of the last action — `Saved`, `Response
received`, `Request cancelled`, `Workspace opened`, and so on — and whether the
current file has unsaved changes (`Modified · saves on switch or close`).
