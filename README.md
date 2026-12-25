# ReqDeck

A local-only, file-based REST API client built with Rust and egui. **Milestones
1–7** are implemented: collapsible per-request cards with a raw-text toggle,
a syntax-highlighted editor with line numbers,
request sending, variables/environments, pretty-printed responses (JSON, YAML,
XML/HTML, CSV/TSV, SSE, and images), fuzzy navigation,
safe explorer file actions, and OpenAPI 3.0 / 3.1 import. The interface uses a
modern flat design (see `crates/reqdeck-egui/src/theme.rs`): a dark theme by
default with an accent-colored wordmark, panels, badges, and a light-mode
toggle in the toolbar.

Build targets: Linux / WSLg and native x64 Windows.

## Run on Linux / WSLg

Requires Rust 1.100.1 or newer and a graphical session (Wayland or X11).
On Ubuntu / Debian:

```sh
sudo apt install build-essential pkg-config libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libx11-dev libvulkan1 mesa-vulkan-drivers libgl1-mesa-dri
cargo run
# Or open a workspace directly:
cargo run -- examples/workspace
# Choose "dev", open users.http, place the cursor in a request, then Ctrl+Enter.
```

The folder picker uses the desktop's XDG portal, without a GTK build dependency.
If no folder picker appears, use **Open path…** to enter a folder directly, or
install and start the portal backend for your desktop (for example,
`xdg-desktop-portal-gtk`). Rfd can also fall back to `zenity` if it is installed.
The command-line workspace argument works without either service. WSLg must be
enabled for the native window to display.

To force X11 if Wayland has rendering problems:

```sh
env -u WAYLAND_DISPLAY cargo run -- examples/workspace
```

On Arch Linux, install `base-devel`, `libxkbcommon`, `libxkbcommon-x11`,
`wayland`, `libx11`, `vulkan-icd-loader`, and `mesa` (plus your GPU's Vulkan
driver). The X11 fallback specifically needs the `libxkbcommon-x11` runtime
library.

## Build and run on Windows

### Native build (recommended)

Install [Rust via rustup](https://rustup.rs/) (Rust 1.100.1 or newer) and **Visual
Studio 2022 Build Tools** with the **Desktop development with C++** workload,
including the MSVC x64 tools and Windows SDK. Use Rust's default Windows MSVC
toolchain; MinGW, WSL, and Linux GUI libraries are not needed for a native build.

From PowerShell in the project folder:

```powershell
rustup default stable-msvc
cargo build --locked --release
.\target\release\reqdeck.exe .\examples\workspace
```

The release `.exe` hides the console and uses the native Windows folder picker.
You can copy it elsewhere and launch it directly; no Rust installation is needed
to run it. Use `cargo run -- examples/workspace` for development with a console.
Use Windows workspace paths, such as `C:\Users\you\api`, not WSL `/mnt/c/...` paths.

### Cross-build from Linux / WSL

On Ubuntu / Debian, install the x64 MinGW-w64 C compiler and Rust target:

```sh
sudo apt install gcc-mingw-w64-x86-64
rustup target add x86_64-pc-windows-gnu
bash scripts/build-windows.sh
```

On Arch Linux, install `mingw-w64-gcc` instead. The script checks prerequisites,
selects the cross-linker, and builds with `Cargo.lock`. The output is:

```text
target/x86_64-pc-windows-gnu/release/reqdeck.exe
```

Extra Cargo arguments can be passed to the script (for example, `--offline`).
It also respects `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER` for a custom linker;
custom C toolchains may additionally need `CC_x86_64_pc_windows_gnu` and
`AR_x86_64_pc_windows_gnu` set. Keep the toolchain's `bin` directory on `PATH`:
Rust also needs `x86_64-w64-mingw32-dlltool` when compiling Windows imports.

With WSL interop enabled, run the executable natively on Windows:

```sh
./target/x86_64-pc-windows-gnu/release/reqdeck.exe 'C:\Users\you\api'
```

Otherwise, copy it to Windows and launch it there. Keep Windows workspaces on the
Windows filesystem for best performance. Cross-building does not require WSLg,
X11, Wayland, or their development libraries.

### Build artifacts and CI

`.github/workflows/build.yml` builds on Linux and Windows
(MSVC), and separately cross-builds Windows (GNU) from Linux. Each build uploads
its executable as a GitHub Actions artifact.

## Controls and file safety

- **Ctrl+O / Open folder**: choose a workspace folder.
- **Open path…**: enter a folder path directly (also works without desktop services).
- **Explorer**: select a text file; directories expand and collapse. The tree
  respects `.gitignore` even outside a Git repository, and always excludes `.git`
  and `.reqdeck`. Symlinks are not followed.
- **Ctrl+S / Save**: save the current buffer.
- **Ctrl+P / Find…**: fuzzy-search workspace files and `###` requests without tabs.
- **Import…**: import a local OpenAPI 3.0 / 3.1 (`.yaml`, `.yml`, or `.json`)
  specification into tag-grouped `.http` files plus an `env/<name>.env` file.
- **New… / Rename… / Delete…** in the explorer operate on files; right-click a
  file for the same actions, or a directory for **New file here…**.
- **Ctrl+Enter / Send**: save and execute the active request card (in **Cards**
  view) or the request under the editor cursor (in **Raw** view). Each card also
  has its own inline **Send** button that works even when the card is collapsed.
- **Pin / Pinned**: pin frequently used request cards across `.http` files into a
  collapsible **PINNED** section at the top of the Explorer sidebar (hidden when
  empty). Clicking a pin autosaves the current buffer and jumps straight to that
  request—expanding and scrolling to it in **Cards** view, or staying in **Raw**
  view and placing the cursor on its block line so **Ctrl+Enter** sends it right
  away. Right-click a pinned item to reorder or unpin it.
- **Cards / Raw**: in the `.http` editor header, switch between collapsible
  per-request cards (default) and full-file plain-text editing. Non-`.http`
  files always open in Raw view.
- **Split (Horizontal / Vertical)**: in the response pane header, switch between a
  horizontal split (request on top, response on bottom) and a vertical split
  (request on the left, response on the right).
- **Env selector & Variables inspector**: choose an `env/*.env` file, or **None**
  for file/session variables only. Changing environments saves the buffer first.
  Click the **Variables** button beside the Env selector to inspect all active
  variables, their winning layer, overrides, and masked secrets.
- Switching files or workspaces, and closing the window, saves modified files.
  A failed save blocks the switch or close and keeps the buffer intact.
- **Refresh** rescans the tree and environment choices; it does not reload or
  discard the buffer. Environment values are read fresh on every send.

Files must be UTF-8 text, at most 8 MiB. Saves are atomic and preserve file
permissions, UTF-8 BOMs, existing LF/CRLF line endings, and the presence or absence
of a final newline. New lines use the file's predominant ending style. Existing
mixed endings are retained by line position. ReqDeck refuses to overwrite a file
that has changed externally since it was loaded. Copy your edits elsewhere before
reopening such a file; the failed-close dialog also offers a clipboard copy.

There are no tabs, accounts, telemetry, or hidden `.reqdeck` workspace state.
User-local UI state—the last opened workspace (reopened automatically when
launching without a CLI path argument) and per-workspace pinned requests—is
stored atomically outside workspaces in `$XDG_STATE_HOME/reqdeck/state.json`
(`~/.local/state/reqdeck/state.json` on Linux/WSL, or
`%LOCALAPPDATA%\reqdeck\state.json` on Windows). Autosave is not a substitute
for backups; forced process termination cannot guarantee a save.

## Navigation and file actions

**Ctrl+P** opens the command-palette quick finder with the search field focused.
Search is case-insensitive, tokenized, and fuzzy across both workspace files
(filenames and POSIX paths) and `###` requests across all `.http` files (request
titles, `# @name` identifiers, HTTP methods, raw unexpanded URLs, and file
paths), including unsaved edits in the currently open `.http` buffer. Use
**Tab** / **Shift+Tab** (or click the scope tabs) to filter between **All**,
**Requests**, and **Files**, **↑ / ↓** or **PageUp / PageDown** to navigate, and
**Enter** or click to open a file or jump directly to a request (expanding and
scrolling to it in **Cards** view, or moving the cursor to its block line in
**Raw** view). **Esc**, clicking outside, or **Ctrl+P** closes the finder. It
respects `.gitignore`, shows at most 200 ranked results, and refreshes
incrementally on opening. If a file is missing, binary, or cannot be
loaded/saved, the finder stays open with an error and retains the original
editor buffer. Cancelling the finder does not save or discard edits; choosing a
different file autosaves as usual.

- **New…** creates an empty file and opens it in the editor. Enter a relative
  path such as `auth/new.http`; parent folders must already exist. Directory
  context menus prefill that directory. Creating a file autosaves the old buffer.
- **Rename…** accepts a new workspace-relative path, including moving a file
  into an existing folder. Renaming the open file retains its contents, cursor,
  undo state, and line endings, and subsequent saves use the new path.
- **Delete…** opens a permanent-deletion confirmation. Modified buffers are
  saved before the confirmation, even if it is later cancelled. **Enter never
  confirms deletion**; click **Delete permanently** explicitly. There is no trash
  or undo. Only that one regular file is removed; directories are never renamed
  or recursively deleted. Deleting the current file clears the editor buffer.

Creation/rename never overwrite another file. Linux renames use atomic
`RENAME_NOREPLACE`; moves must stay on the same filesystem and require filesystem
support for that operation. The unverified non-Linux fallback uses hard links.
File operations reject absolute paths, parent traversal, symlinks, `.git` and
`.reqdeck` internals, and nonportable names (Windows device names, reserved
punctuation, control characters, or trailing dots/spaces). A failed autosave
blocks a mutation. Rename/delete confirmations are bound to the original
workspace and file metadata; changes detected since opening the dialog require
cancelling and reviewing the file again. Externally changed open files are also
checked against their original bytes, even when the buffer is clean.

The tree and environment list refresh after mutations. Renaming a selected
environment within `env/*.env` updates its selection; moving it elsewhere or
deleting it clears the selection to **None**. Already-running HTTP requests keep
their original snapshot. A successfully applied operation with a failed tree
refresh is reported as completed with a warning, not as an operation to retry.

## Sending requests

Select a `.http` file and place the cursor anywhere in a request block (including
its `###` separator, headers, or body). Press **Ctrl+Enter** or click **Send**:

```http
### Get user
GET https://jsonplaceholder.typicode.com/users/1
Accept: application/json

### Create user
POST https://jsonplaceholder.typicode.com/users
Content-Type: application/json

{ "name": "sip" }
```

- Request lines use `METHOD URL [HTTP/version]`. URLs must be absolute `http://`
  or `https://` URLs. HTTP/1.0, HTTP/1.1, and HTTP/2 are accepted as optional versions.
- `###` starts a new block; text after it names the request. A request without a
  separator also works. Blank lines/comments before the request and `#` / `//`
  comments among headers are ignored. Headers use `Name: value` and may repeat.
- A blank line after the request/headers starts the body. Body whitespace and
  comment-like lines are sent literally, including any final newline. `###`
  still marks a new block. Malformed neighbouring blocks do not prevent a valid
  block from being sent.
- **Binary & multipart request bodies**: use `< ./path/to/file.bin` to send raw
  file bytes (no variable expansion on file contents) or `<@ ./path/to/template.json`
  to load a UTF-8 text file (up to 8 MiB) with `{{variable}}` interpolation. Any
  single-line body (or multipart part body) starting with `< ` or `<@ ` (with
  whitespace after the prefix, so XML/HTML like `<html>` is unaffected) is parsed
  as a file directive; to send literal single-line text starting with `< ` or `<@ `,
  bind it in a `@var` and reference `{{var}}` (or set it via `req.setBody` in a
  script). For `Content-Type: multipart/form-data; boundary=<name>`, parts separated
  by `--<name>` / `--<name>--` can mix inline text, `< ./file.bin`, and
  `<@ ./file.json` (up to 32 MiB total). Multipart boundaries and part headers are
  framed with RFC 7578 CRLF (`\r\n`) on the wire, while inline text parts and `<@`
  template files preserve their original line endings (use CRLF in those parts/files
  if targeting a strict RFC 2046 server). Paths resolve relative to the `.http`
  file's folder and must remain inside the workspace (symlinks, absolute paths,
  `.git`, and `.reqdeck` are rejected).
- File-level `@var = value` declarations and `{{variable}}` references are supported
  (see below). Undefined variables prevent sending rather than being sent literally.
- Sending autosaves first; save errors prevent network execution. One request
  runs at a time on a background thread, while editing and navigation remain
  available. There is a 30-second total timeout and a 10-second connection timeout.
- The response shows HTTP status, elapsed time (through body download), and body
  size in bytes. **Body / Headers** switch views; **Copy** copies the current view.
  HTTP 4xx/5xx statuses are normal responses, not discarded as network errors.
- Responses identify their original workspace, file, request, and selected environment even if you
  navigate elsewhere while sending. Only the latest response is kept in memory.
- Redirects are shown, not followed automatically, and cookies are not persisted.
  TLS uses rustls with certificate verification; there is no OpenSSL dependency.
- Response bodies are limited to 16 MiB. The body renderer is chosen from the
  response `Content-Type` (falling back to body sniffing): **JSON** and **YAML**
  open as a foldable, filterable tree with JSONPath copy; **XML/HTML** are
  pretty-printed with syntax highlighting and collapsible elements; **CSV/TSV**
  render as a virtualized table; **Server-Sent Events** render as a per-event
  list with comment, `id`, and `retry` metadata; **PNG/JPEG/WebP/SVG** get an
  inline preview. **Raw** switches to the exact received text; **Copy** uses the
  currently displayed form. A format pill next to the Body tab shows what was
  detected. Invalid or non-UTF-8 markup stays raw/highlighted, and binary bodies
  get a bounded hex preview. The byte count always measures the original body.
- The inline filter (magnifier) narrows JSON/YAML keys and values, XML/HTML lines,
  CSV/TSV rows, SSE events, and response headers, with a live match count.

## Variables and environments

```http
@userId = 1
@displayName = sip

### Get user
GET {{baseUrl}}/users/{{userId}}
Authorization: Bearer {{token}}

### Create user
POST {{baseUrl}}/users
Content-Type: application/json

{ "name": "{{displayName}}" }
```

Create `env/dev.env` with ordinary `NAME=value` lines:

```dotenv
baseUrl=http://localhost:3000
# Reference OS process env vars explicitly when keeping secrets out of git:
token={{$env.API_TOKEN}}
```

Resolution order, **highest precedence first**:

1. **Session variables** (`vars.set(...)` from `.http.js` scripts; in-memory only, inserted literally).
2. **File-level `@name = value`** declarations in the `.http` file.
3. **Selected environment** (`env/<name>.env`).

OS process environment variables never fall back implicitly for plain `{{var}}`.
To read an OS environment variable, reference it explicitly with `{{$env.NAME}}`
(for example, directly in a header or inside `env/dev.env` as `token={{$env.API_TOKEN}}`).
Extracted OS values are inserted literally and never re-expanded for `{{...}}`.

File variables may appear before a request in any block and share one file-wide
scope; later duplicate names win. Declarations in bodies are literal body text,
not variables. File-variable values are literal (quotes are retained).
Env files support blank lines, full-line `#` / `//` comments, an optional leading
`export ` prefix, and optional outer single/double quotes on values. They do not
evaluate shell commands, escapes, or inline comments. Empty values deliberately
override lower-priority values.

`{{var}}` references may be nested in variable values and are substituted in the
method, URL, header names/values, and body. Values are inserted literally: there
is no automatic URL encoding or JSON escaping. Missing variables, malformed
declarations, cycles, and excessive expansion produce an error before any HTTP
worker starts. Environment files and expanded values are bounded to 8 MiB, and
recursive references to 32 levels. Errors name variables/lines, not secret values.
Hover any `{{var}}` or `{{$env.NAME}}` placeholder in Raw or Cards view—or open
the **Variables** inspector in the toolbar—to see the winning layer, overridden
lower layers, and resolved value. Secret-named values (`*SECRET*`, `*TOKEN*`,
`*KEY*`, `*PASS*`, `*AUTH*`, `*CREDENTIAL*`) from `env/*.env`, session scripts,
and `$env.*` (plus any variable that transitively expands one) stay masked.

The selector lists direct `env/*.env` files even when gitignored, so personal
secret environment files can be gitignored while still selectable. Each workspace
starts with **None** selected. If a selected file disappears, sending fails rather
than silently changing environment. **Refresh** updates the list, and values are
reread for each send. Paths escaping the workspace are rejected. Request snapshots
retain the selected environment even if it is changed while the worker is running.

Substitution never rewrites the editor buffer or saves expanded secrets to `.http`
files. No variables or selected-environment state are written to a cache.

### Referencing responses from named requests (`# @name`)

To reuse a value returned by another request (such as a Bearer token from a login
request) without global mutable state, add `# @name <id>` (or `// @name <id>`) in
the source request's preamble, then bind a file-scoped `@var` (or reference it
inline):

```http
### get token (in auth/login.http)
# @name getToken
POST {{baseUrl}}/oauth/token
Content-Type: application/json

{ "client_id": "{{clientId}}", "client_secret": "{{clientSecret}}" }
```

```http
# In users.http — file-scoped variable referencing auth/login.http:
@token = {{auth/login.http#getToken.response.body.access_token}}

# Same-file references omit the file prefix (VS Code REST Client compatible):
# @token = {{getToken.response.body.$.access_token}}

### List users
GET {{baseUrl}}/users
Authorization: Bearer {{token}}
```

- Supported selectors: `response.body.<path>` / `response.body.$.<path>` (JSON
  dot keys, `[index]`, and `["quoted-key"]`; strings are unquoted),
  `response.headers.<Header-Name>` (case-insensitive), `response.body` (raw UTF-8),
  and `response.status`.
- Cross-file paths use workspace-relative POSIX paths ending in `.http`.
- Named responses are cached **in memory only** (never written to disk, bounded to
  32 entries / 32 MiB) when you run the named request—pinning your `get token`
  request in the Explorer sidebar gives one-click refresh from any file.
- Cached responses clear automatically when switching workspaces or environments,
  or via the **Session (N)** toolbar popover, and are re-keyed or evicted on file
  and folder renames/deletes. Extracted response values are inserted literally and
  are never re-expanded as variable templates.

## Scripts (pre-request & post-response hooks)

> See the full user guide in [`docs/scripting.md`](docs/scripting.md) for recipes, API details, and troubleshooting.

ReqDeck supports sandboxed JavaScript hooks via optional `<file>.http.js` sidecar files
(powered by QuickJS-NG via `rquickjs`), keeping `.http` and `.env` files untouched and
fully compatible with VS Code REST Client and IntelliJ HTTP Client:

```text
examples/workspace/users.http      # unchanged .http file
examples/workspace/users.http.js   # paired plain-JavaScript sidecar
```

```js
// @timeout 1500
beforeEach((req, ctx) => {
  req.setHeader("X-Request-Id", crypto.uuid());
});

afterEach((res, req, ctx) => {
  log(`${req.method} ${req.url} -> ${res.status}`);
});

onError((err, req, ctx) => {
  console.error(`${req.method} ${req.url} failed: ${err}`);
});

request("get_user", { // matches `# @name get_user` in users.http
  after(res) {
    test("returns user record", () => {
      expect(res.status).toBe(200);
      expect(res.json()).toHaveKey("id");
    });
    vars.set("last_user_id", res.json().id);
  },
});
```

- **Hooks & assertions:** define file-level (`beforeEach`, `afterEach`, `onError`) and
  per-request (`request(id, { before?, after?, onError? })`, matched by `# @name`)
  synchronous hooks (`async` hooks are rejected).
  - `req` supports `method`, `url`, `body`, `headers` (frozen lowercase snapshot),
    `header` / `allHeaders` / `setHeader` / `addHeader` / `removeHeader`,
    `query` / `setQuery` / `removeQuery`, `json()`, `setBody`, `setJson` (sets
    `Content-Type: application/json` if absent), and `abort(msg)`.
  - `res` is read-only and guaranteed non-null in `after(res, req, ctx)` /
    `afterEach(res, req, ctx)` (`status`, `reason`, `url`, `elapsedMs`, `headers`,
    `header`, `allHeaders`, lazy `text()` / `json()` capped at 8 MiB with
    `res.truncated`). Transport/network failures run `onError(err, req, ctx)` instead.
  - `expect(actual)` (with `.not`) provides `toBe`, `toEqual`, `toContain`, `toMatch`,
    `toBeTruthy`, `toHaveKey`, `toHaveLength`, `toBeOneOf`, `toBeType`,
    `toBeGreaterThan`, and `toBeLessThan`. Bare `expect(...)` fails fast; `test(name, fn)`
    records named pass/fail results without aborting later `test(...)` blocks.
  - Helpers: `log`, `console.log/warn/error`, `fail`, `vars.get/require/set/unset/env`,
    `crypto.uuid/sha256/hmacSha256`, `base64.encode/decode`, `url.encode/decode`, `now`.
- **Session variables & precedence:** `vars.set` / `vars.unset` stage per hook and commit
  only when the hook finishes without throwing. Precedence is
  `Session (vars.set, literal) → File (@var) → Environment (env/*.env)`; OS process env
  is read explicitly via `{{$env.NAME}}` or `vars.env("NAME")`.
  Script variables are bounded (64 entries / 1 MiB), live in memory only, and clear with
  cached responses on workspace/environment switch or via the **Session (N)** / **Variables**
  toolbar popovers.
- **Navigation & edit-run workflow:** `.http` files show a 1-click `<file>.http.js` pill
  (or `+ Script` to scaffold one pre-populated with `# @name` ids) using a cheap
  file-existence check—JS is never parsed or executed on file open. While editing
  `.http.js`, `Ctrl+Enter` or **Re-run** autosaves the script and re-runs the paired
  `.http` request in place while keeping the **Scripts** tab visible; clicking any
  `file:line` error jumps straight to that line.
- **Trust & revocation:** the first Send with a sidecar in an untrusted workspace prompts
  with **Trust scripts**, **Send without scripts**, **View script**, and **Cancel**. Trust
  is workspace-wide (sidecars added later, including via `git pull`, run without a new prompt),
  stored in user-local `state.json` (never inside the workspace), and can be reversed
  anytime via **Revoke script trust** in the workspace menu. Scripts cannot access the
  filesystem, modules, or direct network APIs, but they **can** read all workspace and
  process variables (including `env/*.env` secrets and cached responses) and transmit
  them by changing the outgoing request, so only trust scripts you have reviewed. Use the
  **Scripts** toolbar toggle to bypass sidecars completely.
- **Limits, masking & caveats:**
  - Fresh QuickJS runtime per send: 64 MiB heap cap, 256 KiB script stack, 2 s per-hook
    deadline (leading `// @timeout <ms>` and `// @memory <MiB>` directives may only lower
    defaults: 50–2000 ms, 8–64 MiB), 1 MiB sidecar size cap, no symlinks, and logs capped
    at 256 entries / 64 KiB.
  - **What scripts cannot do:** no filesystem, network, subprocess, `import`/`require`,
    or response mutation.
  - **Best-effort secret masking:** log lines mask exact values (≥ 4 chars, longest-first)
    for secret-named variables (`*SECRET*`, `*TOKEN*`, `*KEY*`, `*PASS*`, `*AUTH*`,
    `*CREDENTIAL*`) from `env/*.env`, script session vars, and OS process env, plus any OS
    process env var accessed via `{{$env.NAME}}` or `vars.env()` without mangling unrelated
    shell variables.
  - **Best-effort timeout:** QuickJS checks its interrupt handler every 10,000 loop jumps
    (not inside long native calls like `JSON.parse` on huge inputs). Every host callback
    and HTTP body download chunk also checks cancellation, and the UI offers an immediate
    **Cancel** button while a request is in flight.

## Editor and response polish

`.http` files open in **Cards** view by default (with a **Cards / Raw** toggle in
the editor header):

- Files with 2 or more `###` blocks open collapsed for a quick endpoint overview,
  showing a color-coded HTTP method badge, request name, URL preview, parse-error
  badge (if invalid), and an inline **Send** button that runs even while collapsed.
- Single-request files open expanded and focused; empty or preamble-only files
  render the full raw editor immediately so typing starts with zero extra clicks.
- Leading comments and `@var = value` declarations appear in a collapsible
  **File variables** / **File header** card at the top.
- The card action bar provides a quick substring filter (matching name, method,
  or URL), **Expand all** / **Collapse all**, and **+ Request** to append a new
  block. Card edits splice directly into the single in-memory buffer with real
  file line numbers, preserving line endings, BOMs, and atomic autosave, with no
  on-disk `.reqdeck` state.

The editor highlights `.http` separators, methods, URLs, header names, comments,
declarations, and placeholders; `.env` files also highlight assignments. Line
numbers use the actual text layout and scroll with the editor. Lines do not soft
wrap, so each number always denotes a logical source line and cursor-based sending
remains accurate. Highlighting does not change file contents or line endings.

JSON response formatting runs on the HTTP worker, preserves member order and
arbitrary-precision numbers, and leaves the original bytes available via **Raw**.
Invalid, excessively deep, or excessively large pretty output falls back to raw
text (pretty output is capped at 32 MiB). Formatting is a view, not a lossless JSON
editor: duplicate object keys may collapse in the pretty view; Raw retains them.

The same worker prepares the other response formats so the UI stays responsive:
XML/HTML are pretty-printed only when well-formed (HTML is handled leniently),
YAML is converted to the same foldable tree as JSON (multi-document streams become
an array; non-string keys are stringified), CSV/TSV parsing is bounded to 20,000
rows and 256 columns, and SSE parsing is bounded to 10,000 events. All preparation
is display-only and never modifies the received bytes: the raw view and copied
payloads always reflect the original response, and nothing is written to disk.

## OpenAPI import

Click **Import…** in the toolbar to import a local OpenAPI 3.0 or 3.1 file
(`.yaml`, `.yml`, or `.json`, up to 8 MiB):

- Choose a file with **Browse…** or enter a path directly and click **Load**
  (works without desktop portals). Swagger 2.0 files are rejected with a clear
  message pointing to OpenAPI 3.0/3.1.
- Endpoints are grouped by their first tag into portable `.http` files under a
  configurable workspace-relative folder (defaulting to the slugified API title);
  untagged operations go into `default.http`.
- Local `#/...` JSON Pointer `$ref`s are resolved with cycle and depth guards;
  external or broken `$ref`s are reported as non-fatal warnings.
- Request bodies are synthesized from explicit examples, defaults/enums, or
  OpenAPI 3.0/3.1 schemas (`allOf`, `oneOf`/`anyOf`, nullable types, format
  hints, omitting `readOnly` properties). Required query parameters use active
  `?`/`&` continuation lines; optional query parameters are emitted as commented
  continuations so requests stay clean and runnable.
- When **Generate environment file** is enabled (default), a matching
  `env/<name>.env` file is created with `baseUrl` from `servers` (alternative
  servers are commented, relative server URLs are prefixed with
  `http://localhost:8080` with a warning, and secrets are never written).
- Importing autosaves the active buffer first, validates every destination
  against ReqDeck's no-overwrite/symlink/containment rules before writing,
  refreshes the explorer and environment list, opens the first generated `.http`
  file, and auto-selects the new `.env` file only if no environment is currently
  selected.

## Nix development shell

A flake is provided for a reproducible toolchain (latest stable Rust, `rust-analyzer`,
`clippy`, `rustfmt`, plus the Vulkan/X11/Wayland libraries `eframe` needs):

```sh
nix develop          # or `direnv allow` if you use direnv + nix-direnv
cargo run            # build/run reqdeck
nvim .               # rust-analyzer is on PATH
nix build            # ./result/bin/reqdeck
```

The shell and package wrapper put `libdbus-1.so.3` on `LD_LIBRARY_PATH` and
provide `zenity`, so **Open folder…** can use the XDG portal (or its zenity
fallback). **Open path…** still works without desktop services.

## Checks

```sh
cargo fmt --check
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Tests cover the explorer, file/ workspace autosave, failure handling, external-edit
protection, line-ending preservation, Unix permissions, and workspace containment.
Parser and local-server HTTP tests cover block selection, methods/headers/bodies,
timeouts, redirects, error statuses, binary/empty responses, and response limits.
Tests also cover variable precedence, recursion/error cases, fresh environment
loading, secret-safe autosave, environment switching, UTF-8-safe syntax coloring,
unwrapped line-number alignment, hover provenance, secret-masked previews, and
pretty/raw JSON fidelity. Response-format tests cover Content-Type mapping and
sniffing, XML/HTML pretty printing and folds, YAML tree conversion, RFC 4180
CSV/TSV parsing, SSE event parsing, and the markup/YAML/SSE highlighters; headless
UI tests exercise each renderer, its raw toggle, filtering, folding, and the image
preview (including an inline SVG).
Milestone-5 tests live alongside the implementation in `crates/reqdeck-core/src/`
and `crates/reqdeck-egui/src/` (`finder.rs`, `file_dialog.rs`, `file_ops.rs`,
`explorer.rs`, `workspace.rs`, and `app.rs`). They
cover ranking, Unicode, keyboard/modal behavior, autosave and cancellation,
collisions (including a late Linux rename destination), traversal/symlink guards,
stale confirmations, active-buffer preservation, environment updates, and refresh
failures. Headless egui tests exercise Ctrl+P and opening a result in the full UI;
all tests run with `cargo test --workspace` without a native window or network access beyond
the loopback test servers.
Native WSLg/X11 smoke tests have also verified editing, Ctrl+S, autosave on file and
workspace switches, save-on-close, and failed-close recovery. The native folder
picker still requires a working portal or Zenity; direct-path opening was verified
in a WSLg session without those services. For a native smoke test, launch the
sample workspace, edit `users.http`, select `auth/login.http`, and verify the edits
were saved; also test Ctrl+S, Ctrl+O, and closing after an edit. Milestone-2 native
smoke tests against a local server verified Ctrl+Enter and Send, POST body fidelity,
autosave-before-send, navigation during a request, and response/error rendering.
Milestone-3/4 native smoke tests verified None/dev/prod selection, gitignored
secrets, process fallback, missing-variable errors, highlighted line-numbered
editing, and pretty/raw JSON views against a local HTTP server.
Native milestone-5 WSLg/X11 smoke tests verified Ctrl+P navigation, create/rename
and subsequent saves, collision errors, cancelled/confirmed deletion, and
directory-context-menu creation using a disposable workspace.

Windows GUI smoke testing is separate from build/automated-test validation:
launch the `.exe`, open a folder via the native picker and **Open path…**, edit
and save a CRLF file, create/rename/delete a file, send a request, and close after
an edit. Native Windows GUI launch has not yet been verified in this Linux
development environment.

## License

Licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option. Bundled third-party icon and font assets retain their respective
licenses under `crates/reqdeck-egui/assets/`.
