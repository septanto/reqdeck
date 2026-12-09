# Files & safety

Posterman treats your files as the source of truth. This page explains what it
writes, when, and what it refuses to do.

## What is (and is not) stored

**Inside your workspace: nothing but your own files.** There is no `.posterman`
folder, no project database, no lock files, and no cached responses. If you
delete Posterman, your workspace is unchanged.

**Outside your workspace: one small state file.**

| Platform | Path |
|---|---|
| Linux / WSL | `$XDG_STATE_HOME/posterman/state.json` (default `~/.local/state/posterman/state.json`) |
| Windows | `%LOCALAPPDATA%\posterman\state.json` |

It holds:

- the **last opened workspace** (reopened when you launch without a path);
- **UI preferences**: theme, split direction, sidebar visibility, and whether
  `.http` files open in Cards or Raw view;
- **pinned requests** per workspace;
- **trusted workspaces** for [scripts](scripting.md).

The file is written atomically. It never contains request data, responses, or
secrets. Delete it to reset Posterman's memory.

**Never written anywhere:** expanded variable values, resolved secrets, response
bodies, and script variables. Substitution happens at send time and only in
memory.

## Saving

- **Ctrl+S** saves; the toolbar Save button is highlighted when there are
  unsaved changes, and a dot appears next to the file in the Explorer.
- **Autosave happens when you switch files, switch workspaces, change the
  environment, or close the window** — and before every send and every file
  operation.
- A **failed save blocks the action** (the switch, close, send, or file
  operation) and keeps your buffer intact, so you never lose edits silently.
- If a save fails while closing, a dialog offers **Keep editing**, **Copy buffer
  to clipboard**, and **Discard edits and close**.

Autosave is not a backup: a forcibly killed process cannot save. Keep your
workspace in version control.

### Lossless writes

Files must be **UTF-8 text, at most 8 MiB**. Saves are atomic and preserve:

- file permissions;
- a UTF-8 BOM, if present;
- existing LF / CRLF line endings (new lines use the file's predominant style;
  mixed endings are kept per line);
- whether or not the file ends with a newline.

### External changes

Posterman refuses to overwrite a file that **changed on disk since it was
loaded** — even if your buffer has no unsaved edits. Copy your work elsewhere
(the close dialog offers a clipboard copy) and reopen the file to pick up the
external version. This protects you from clobbering a `git pull`, a formatter,
or another editor.

## File operations

Create, rename, and delete from the Explorer toolbar or a right-click menu.

- **New file / New folder** take a workspace-relative path. Parent folders must
  already exist; directory context menus prefill the folder.
- **Rename** accepts a new workspace-relative path, so it can also move a file
  or folder into an existing folder. Renaming the open file keeps its contents,
  cursor, undo state, and line endings.
- **Delete** is **permanent** — there is no trash and no undo. The confirmation
  requires an explicit click on **Delete permanently**; pressing **Enter** never
  confirms. Only **empty folders** can be deleted; nothing is removed
  recursively.

Safety rules applied to every operation:

- Creation and rename **never overwrite** an existing file or folder. On Linux
  this is an atomic no-replace rename; moves must stay on the same filesystem.
- Absolute paths, `..` traversal, symlinks, `.git` and `.posterman` internals,
  and non-portable names (Windows device names, reserved punctuation, control
  characters, trailing dots or spaces) are rejected.
- Confirmations are bound to the file's identity and metadata at the time the
  dialog opened. If something changed since then, cancel and review again.
- A failed autosave blocks the mutation.
- After a mutation the tree and environment list refresh. Renaming the selected
  environment inside `env/` keeps it selected; moving it elsewhere or deleting
  it resets the selection to **None**.
- If the refresh fails after a successful operation, Posterman reports the
  operation as completed with a warning rather than asking you to retry.
- Renaming or deleting a `.http` file does **not** touch its `.http.js` sidecar;
  the dialog reminds you so scripts are not orphaned silently.

## Browsing

- The Explorer and the Ctrl+P finder respect `.gitignore` — even outside a Git
  repository — and always exclude `.git` and `.posterman`.
- **Symlinks are never followed**, so a link cannot expose files outside the
  workspace.
- Environment files directly inside `env/` are listed even when gitignored, so
  local-only environments stay selectable.

## Network behaviour

- Requests go straight from your machine to the URL you wrote. No proxy, no
  telemetry, no accounts.
- TLS certificates are verified (rustls; no OpenSSL dependency).
- Redirects are shown, not followed automatically; cookies are not persisted.
- Only the latest response per request is kept, in memory, for the session.
