# Scripting Guide

ReqDeck lets you run sandboxed JavaScript before a request is sent and after a response arrives—without modifying your `.http` or `.env` files. Your `.http` files remain 100% compatible with VS Code REST Client and IntelliJ HTTP Client.

## Quick start

Every `.http` file can have a paired JavaScript **sidecar** in the same folder named `<file>.http.js`:

```text
api/users.http       # standard HTTP file (unchanged)
api/users.http.js    # optional ReqDeck script
```

### 1. Name the requests you want to target

Add `# @name <id>` above any request block you want per-request hooks for:

```http
### Login
# @name login
POST {{baseUrl}}/login
Content-Type: application/json

{ "email": "{{email}}", "password": "{{password}}" }

### Create user
# @name create_user
POST {{baseUrl}}/users
Content-Type: application/json

{ "name": "Ada" }
```

### 2. Create the sidecar script

The quickest way is to expand a request card, open its **Before send** or **After response** tab, and start typing. ReqDeck adds the `# @name` and the script file if they are missing (see [Scripts in cards](#scripts-in-cards)).

To start from a full template instead:

Open `users.http` in ReqDeck and choose **Create script…** from the `⋯` menu in the editor header. ReqDeck creates `users.http.js` pre-populated with your `# @name` request IDs and opens it for editing.

```js
// api/users.http.js
// @timeout 1500

// Runs before every request in users.http
beforeEach((req, ctx) => {
  req.setHeader("Accept", "application/json");
  req.setHeader("X-Request-Id", crypto.uuid());
});

// Runs after every HTTP response in users.http
afterEach((res, req, ctx) => {
  log(`${req.method} ${req.url} -> ${res.status} ${res.reason}`);
});

// Runs when a request fails at the transport/network layer (no HTTP response)
onError((err, req, ctx) => {
  console.error(`${req.method} ${req.url} failed: ${err}`);
});

// Per-request hooks matched by `# @name`
request("login", {
  after(res) {
    test("returns access token", () => {
      expect(res.status).toBe(200);
      expect(res.json().access_token).toBeType("string");
    });
    vars.set("token", res.json().access_token);
  },
});

request("create_user", {
  before(req) {
    req.setHeader("Authorization", `Bearer ${vars.require("token")}`);
  },
  after(res) {
    test("creates user", () => {
      expect(res.status).toBeOneOf([200, 201]);
      expect(res.json()).toHaveKey("id");
    });
    vars.set("last_user_id", res.json().id);
  },
});
```

### 3. Send and trust

Press **`Ctrl+Enter`** (or click **Send**):

1. The first time you send a request with a sidecar in a workspace, ReqDeck asks **"Trust scripts in this workspace?"** with four options:
   - **Trust scripts** — allow scripts in this workspace and run the request.
   - **Send without scripts** — send once while ignoring the sidecar.
   - **View script** — open the `.http.js` file to inspect it first.
   - **Cancel** — abort without touching your previous response.
2. Open the **Scripts** tab in the response pane to view hook timings, test pass/fail badges, warnings, and logs.

> **Trust scope and data access:** trust applies to the whole workspace, so a `.http.js` sidecar added later (including via `git pull`) runs without a new prompt. Scripts are sandboxed from filesystem, module, and direct network APIs, but they can read every variable available to the workspace — including `env/*.env` secrets, OS process environment variables via `vars.env()`, and cached response values — and can send those values anywhere by changing the request URL, headers, or body. Only trust sidecars you have reviewed.

---

## Editing & running workflow

- **1-click file switching:** In a `.http` file with a sidecar, click **Script on** (or **Script off** / **Script not trusted**) in the editor header to jump to the script. In a `.http.js` file, click `← <file>.http` to jump back.
- **Re-run right from `.http.js`:** While editing a sidecar, press **`Ctrl+Enter`** or click **Re-run** in the header. ReqDeck autosaves your script and re-runs the last active request from the paired `.http` file while keeping the **Scripts** tab visible.
- **Click-to-jump on errors:** Any hook error or failed `test()` shows a clickable `file:line` badge in the **Scripts** tab. Clicking it opens the sidecar at that line without hiding the report.
- **Turn scripts off temporarily:** Choose **Run scripts** in the main menu to skip sidecars completely—even if a sidecar has syntax or validation errors. The editor header shows **Script off** while they are skipped.
- **Cancel a slow script:** While a request or script is running, click **Cancel** in the response pane or status bar to stop it immediately and unblock sending.
- **Revoke workspace trust:** Open the workspace menu at the top of the sidebar and click **Revoke script trust**. Trust is stored only in your user-local `state.json`, never inside the workspace folder.

---

## Scripts in cards

Each expanded card has a **Before send** and an **After response** tab for that request's `before` and `after` hooks. They show and edit part of `<file>.http.js`; nothing is stored anywhere else.

- **First script:** the first edit adds a `# @name` made from the request title and creates the script file, if either is missing. New hooks are written as `before(req, ctx)` and `after(res, req, ctx)`.
- **Insert:** lists the snippets and API entries that work in the open tab. A snippet that needs a name the hook doesn't have, such as `ctx`, is turned off.
- **Results:** the tab shows how its hook did in the last run and highlights failed lines. After the script changes, results are marked **Last run** until you send again.
- **Saving:** script edits are saved together with the `.http` file. If the script was changed outside ReqDeck, the card keeps your edit, pauses sending, and offers **Discard edit and reload**.
- **Read-only hooks:** a hook that isn't written out in place, such as `after: checkToken`, or a script with a syntax error, can only be edited in the script file. The card says why and links to the line.
- **Whole-file hooks:** `beforeEach`, `afterEach`, and `onError` stay in the script file.
- **Changing a name:** click the `@name` in the card header. ReqDeck also updates `request("<name>", ...)` in the script and `{{<name>.response...}}` references in the same `.http` file. It doesn't update references from other files, or names changed in Raw view.

---

## Hook lifecycle

When you send a request, ReqDeck runs these steps in order:

1. **Resolve variables** (`{{var}}` and `# @name` response references) so `before` hooks see concrete URLs, headers, and bodies (ready for hashing/signing).
2. **Evaluate `<file>.http.js`** (`load`) to register top-level hooks.
3. **`beforeEach(req, ctx)`**
4. **`request(id).before(req, ctx)`** (if the request has a matching `# @name` registration)
5. **Send HTTP request** — skipped if a `before` hook throws, calls `req.abort()`, or you click **Cancel**.
6. **Post-send hooks:**
   - **When an HTTP response arrives (any status, including 4xx/5xx):**
     - `request(id).after(res, req, ctx)`
     - `afterEach(res, req, ctx)`
   - **When a transport/network error occurs before receiving a response (DNS, TCP, TLS, timeout):**
     - `request(id).onError(err, req, ctx)`
     - `onError(err, req, ctx)`

Key behaviors to keep in mind:

- **Hooks are synchronous.** `async` hook functions and returned Promises are rejected with a `TypeError`.
- **Top-level, single registration.** Call `beforeEach`, `afterEach`, `onError`, and `request` only at top level while the file loads—not inside another hook. `beforeEach`, `afterEach`, and `onError` may each be called at most once per file, and each `request(id, ...)` ID must be unique.
- **Separate response and transport-error paths.** `after` and `afterEach` only run when an HTTP response arrives, so `res` is guaranteed non-null (no `if (!res) return;` checks needed). Transport failures run `onError` hooks with the error message string as their first argument.
- **`after` errors never hide the HTTP response.** If an `after` / `afterEach` hook throws or a `test()` fails, the response **Body** and **Headers** remain visible, and a red badge appears on the **Scripts** tab.
- **`onError` preserves the transport error.** Errors thrown inside `onError` are recorded in the **Scripts** tab (auto-focusing **Scripts**), while clean `onError` runs keep the network error on **Body** with logs and timings inspectable on **Scripts**.
- **`before` errors auto-open the Scripts tab.** If a `before` hook fails or calls `req.abort()`, no network request is sent and the **Scripts** tab opens automatically so you can read logs and jump to the failing line.
- **Fresh runtime per send.** Each send runs in a brand-new JavaScript realm. Share data between `before`, `after`, and `onError` of the *same* send using `ctx.run`, and share values *across* requests using `vars.set()`.

---

## Session variables (`vars`)

Use `vars` to read resolved variables and pass values from one request to another (such as an auth token or newly created ID).

```js
vars.get("token");             // string or undefined (Session > File @var > Env)
vars.require("token");         // string, or throws if not set
vars.set("token", "abc123");   // accepts string, number, or boolean
vars.unset("token");           // removes from the session overlay
vars.env("API_SIGNING_SECRET"); // explicitly reads an OS process env var (string or undefined)
```

### Variable precedence

Highest priority first:

1. **Session variables** (`vars.set(...)`)
2. **File `@var = value`** declarations in the `.http` file
3. **Selected environment** (`env/*.env`)

OS process environment variables are never read implicitly by `vars.get()` or `{{name}}`. Use `vars.env("NAME")` in scripts or `{{$env.NAME}}` in `.http` / `env/*.env` files when you want an OS environment variable.

Important details:

- **Per-hook transactions:** Within a hook, `vars.get()` immediately sees values written by `vars.set()` / `vars.unset()`. If the hook throws an error, its writes are rolled back instead of being committed.
- **Module-scope writes:** `vars.set()` / `vars.unset()` may also be called while the sidecar is being evaluated (outside a hook). Those writes are committed once the file loads successfully; if evaluation fails, they are discarded.
- **Variables resolve before `before`:** Calling `vars.set()` in `before` makes the value available to later hooks and future sends—not to `{{...}}` placeholders already expanded in the current request. To modify the current request, mutate `req` directly.
- **Literal insertion:** Script-set values are never re-expanded for `{{...}}` placeholders, preventing accidental template injection when storing API response strings.
- **Runtime overrides:** `vars.set("foo", ...)` overrides both `@foo` in the `.http` file and `foo` in `env/*.env`. Calling `vars.unset("foo")` (or removing it in the **Variables** / **Session** popover) immediately falls back to the underlying file or environment value.
- **Inspecting & clearing:** Click **Variables** in the toolbar to inspect all active variables across `Session`, `File`, and `Env` (with override indicators and layer filtering), or click **Session N** to manage script variables alongside cached `# @name` responses. Session state lives in memory only and clears automatically when you switch workspaces or environments.

---

## API reference

### Hook registration

| Global | Signature | Cardinality | Description |
|---|---|---|---|
| `beforeEach(fn)` | `fn(req, ctx)` | Max once per file | Runs before every request in the paired `.http` file (`req` is mutable). |
| `afterEach(fn)` | `fn(res, req, ctx)` | Max once per file | Runs after every HTTP response in the paired `.http` file (`res` is non-null; `req` is read-only). |
| `onError(fn)` | `fn(err, req, ctx)` | Max once per file | Runs when transport/network fails before receiving an HTTP response (`err` is a string; `req` is read-only). |
| `request(id, hooks)` | `id: string`, `hooks: { before?, after?, onError? }` | Max once per `id` per file | Registers per-request hooks matching `# @name <id>` in the paired `.http` file. Unknown keys on `hooks` throw a `TypeError`. |

### `reqdeck`

| Member | Description |
|---|---|
| `reqdeck.version` | Current ReqDeck version string. |

### `req` (request object)

Mutable in `beforeEach` and `request.before` hooks; read-only in `after`, `afterEach`, and `onError` hooks. Writing unknown properties on `req`, directly mutating `req.headers`, or mutating `req` after the request has been sent throws an error.

| Member | Description |
|---|---|
| `req.method` | HTTP method string (get/set). |
| `req.url` | Full URL string (get/set). |
| `req.body` | Request body string or `null` (get/set). Binary (`< path`) and multipart bodies appear as `null`; calling `req.setBody(...)` / `req.setJson(...)` overrides them with a literal text body (never interpreting `< path`). For multipart requests, do not change, duplicate, or remove `Content-Type` (or its `boundary`) without also replacing the body—mismatched multipart headers fail before sending. |
| `req.headers` | Frozen object of lowercased header names to values (duplicate values joined with `", "`). |
| `req.header(name)` | First header value matching `name` (case-insensitive), or `undefined`. |
| `req.allHeaders(name)` | Array of all values for `name` (case-insensitive). |
| `req.setHeader(name, value)` | Replaces all headers matching `name` (or adds if absent). |
| `req.addHeader(name, value)` | Appends a header while preserving duplicates. |
| `req.removeHeader(name)` | Removes all headers matching `name` (case-insensitive). |
| `req.query(name)` | First query parameter value matching `name`, or `undefined`. |
| `req.setQuery(name, value)` | Replaces (or appends) query parameter `name` on `req.url`. Accepts string, number, or boolean. |
| `req.removeQuery(name)` | Removes all query parameters matching `name` from `req.url`. |
| `req.json()` | Lazily parses `req.body` as JSON on each call (returns a fresh object). |
| `req.setBody(text)` | Sets `req.body` to `text` (or `null` to clear). |
| `req.setJson(value)` | Serializes `value` as JSON, sets `req.body`, and sets `Content-Type: application/json` if no `Content-Type` header is already present. |
| `req.abort(message)` | Immediately stops the send before any network call and records the reason on the **Scripts** tab. |

### `res` (response object, read-only)

Passed as the first argument to `after(res, req, ctx)` and `afterEach(res, req, ctx)`. Guaranteed non-null because `after` hooks only run when an HTTP response (2xx/3xx/4xx/5xx) is received.

| Member | Description |
|---|---|
| `res.status` | Numeric HTTP status code (e.g. `200`). |
| `res.reason` | HTTP status reason phrase (e.g. `"OK"`). |
| `res.url` | Final response URL string. |
| `res.elapsedMs` | Request duration in milliseconds. |
| `res.headers` | Frozen object of lowercased response header names to values. |
| `res.truncated` | `true` if the response body exceeded the 8 MiB script-visible cap. |
| `res.header(name)` | First response header matching `name` (case-insensitive), or `undefined`. |
| `res.allHeaders(name)` | Array of all values for `name` (case-insensitive, useful for `Set-Cookie`). |
| `res.text()` | Lazily decodes the response body as UTF-8 text (capped at 8 MiB). |
| `res.json()` | Lazily parses `res.text()` as JSON and caches the result. |

### `ctx` (context object)

| Property | Description |
|---|---|
| `ctx.run` | Plain scratch object shared across all hooks of a single Send. |
| `ctx.file` | Workspace-relative POSIX path of the `.http` file (e.g. `"api/users.http"`). |
| `ctx.requestId` | The `# @name` ID of the request, or `null` if unnamed. |
| `ctx.requestName` | The `###` title of the request block. |
| `ctx.env` | Selected environment name (e.g. `"dev"`), or `null` when **None** is selected. |

### Assertions & tests (`test`, `expect`, `fail`)

Use `test(name, fn)` for named checks that keep running even if an earlier check fails. Use bare `expect(...)` when you want to fail fast and stop the rest of the hook.

```js
test("valid user response", () => {
  expect(res.status).toBe(200);
  expect(res.elapsedMs).toBeLessThan(1000);
  expect(res.json().roles).toContain("admin");
  expect(res.json().roles).toHaveLength(2);
  expect(res.json().email).not.toBe("");
});
```

All `expect(actual)` matchers also support `.not` (e.g. `expect(x).not.toContain("error")`):

| Matcher | Passes when |
|---|---|
| `toBe(expected)` | Strict identity (`Object.is(actual, expected)`). |
| `toEqual(expected)` | Deep structural equality for primitives, arrays, and plain objects. |
| `toContain(item)` | String substring or array element match (deep-equal). |
| `toMatch(pattern)` | String matches `RegExp` or regex pattern string. |
| `toBeTruthy()` | `Boolean(actual)` is `true`. |
| `toHaveKey(key)` | Object has own property `key`. |
| `toHaveLength(n)` | String or array has `.length === n`. |
| `toBeOneOf(array)` | `actual` matches an item in `array` (`Object.is`). |
| `toBeType(type)` | Type matches `"string"`, `"number"`, `"boolean"`, `"object"`, `"array"`, `"null"`, `"undefined"`, or `"function"`. |
| `toBeGreaterThan(n)` | Both are numbers and `actual > n`. |
| `toBeLessThan(n)` | Both are numbers and `actual < n`. |
| `fail(message)` | Immediately throws an `AssertionError`. |

### Built-in helpers

| Helper | Description |
|---|---|
| `log(...args)` | Writes a log line to the **Scripts** tab (objects are JSON-formatted). |
| `console.log / warn / error` | Writes level-tagged log lines to the **Scripts** tab. |
| `crypto.uuid()` | Random UUID v4 string. |
| `crypto.sha256(text)` | Lowercase hex SHA-256 digest of UTF-8 `text`. |
| `crypto.hmacSha256(key, text)` | Lowercase hex HMAC-SHA256 digest of UTF-8 `text` using `key`. |
| `base64.encode(text)` / `base64.decode(text)` | Standard Base64 UTF-8 encode/decode. |
| `url.encode(text)` / `url.decode(text)` | RFC 3986 percent-encoding/decoding. |
| `now()` | Current UTC timestamp in milliseconds since Unix epoch. |

---

## Common recipes

### HMAC request signing

```js
beforeEach((req) => {
  const ts = String(Math.floor(now() / 1000));
  const secret = vars.require("API_SIGNING_SECRET");
  const payload = `${ts}.${req.method}.${req.body || ""}`;
  req.setHeader("X-Timestamp", ts);
  req.setHeader("X-Signature", crypto.hmacSha256(secret, payload));
});
```

### Adding query parameters and JSON body

```js
request("search_items", {
  before(req) {
    req.setQuery("limit", 25);
    const cursor = vars.get("next_cursor");
    if (cursor) {
      req.setQuery("cursor", cursor);
    } else {
      req.removeQuery("cursor");
    }
  },
  after(res) {
    const cursor = res.json().next_cursor;
    if (cursor) {
      vars.set("next_cursor", cursor);
    } else {
      vars.unset("next_cursor");
    }
  },
});
```

### Guarding a dangerous request before sending

```js
request("delete_all", {
  before(req, ctx) {
    if (ctx.env === "prod") {
      req.abort("Refusing to run delete_all against prod");
    }
  },
});
```

### Tracking timing across `beforeEach`, `afterEach`, and `onError`

```js
beforeEach((req, ctx) => {
  ctx.run.requestId = crypto.uuid();
  req.setHeader("X-Request-Id", ctx.run.requestId);
});

afterEach((res, req, ctx) => {
  log(`Request ${ctx.run.requestId} finished with ${res.status} in ${res.elapsedMs} ms`);
});

onError((err, req, ctx) => {
  console.error(`Request ${ctx.run.requestId} failed: ${err}`);
});
```

---

## Limits, directives & safety

### Per-file directives

You can place leading `// @timeout` and `// @memory` directives in comments at the top of a `.http.js` file. They can only **lower** the defaults:

```js
// @timeout 500
// @memory 16

beforeEach((req) => {
  req.setHeader("X-Request-Id", crypto.uuid());
});
```

| Limit | Default | Allowed directive range |
|---|---|---|
| Per-hook timeout | `2000` ms | `50`–`2000` ms |
| Runtime memory | `64` MiB | `8`–`64` MiB |
| Script stack | `256` KiB | fixed |
| Sidecar file size | `1` MiB (UTF-8, regular file, no symlinks) | fixed |
| Script-visible response body | `8` MiB (`res.truncated` set if larger) | fixed |
| Logs per send | `256` lines / `64` KiB | fixed |
| Session script variables | `64` entries / `1` MiB total | fixed |

### Secret masking in logs

Log lines written via `log()` / `console.*` apply best-effort masking (replacing exact values of 4+ characters with `***`) for:

1. Secret-named values (`*SECRET*`, `*TOKEN*`, `*KEY*`, `*PASS*`, `*AUTH*`, `*CREDENTIAL*`) from the selected `env/*.env` file
2. Process environment variables that were accessed (via `{{$env.NAME}}` or `vars.env()`) or have secret-like names
3. Script variables (`vars.set`) with secret-like names

Values are remembered until you switch workspace or environment or clear the whole session, so one copied into another variable by an earlier request stays masked in later logs.

Secret-named variables from `env/*.env`, session scripts, and `$env.*` are also always masked in hover tooltips and the **Variables** / **Session (N)** popovers.

### What scripts cannot do

- No filesystem access (`fs`, reading/writing files)
- No network access (`fetch`, sockets, extra HTTP requests)
- No module loading (`import`, `require`) or OS/process APIs (`process`, `os`, `std`)
- No response mutation (`res` is strictly read-only)
- No automatic execution on file open, save, or environment switch

**Scripts are sandboxed, not a data boundary.** They can read all variables available to the workspace (selected environment files, process environment variables via `vars.env()`, script variables, and cached `# @name` response values) and can transmit those values by changing the request URL, headers, or body. Workspace trust also applies to sidecars added later (for example by `git pull`), so only trust workspaces and sidecars you have reviewed.

### Good to know

- **Timeout granularity:** QuickJS checks its timeout every 10,000 loop jumps rather than inside long native calls (such as `JSON.parse` on very large inputs). Host callbacks and HTTP downloads also check cancellation, and you can always click **Cancel** immediately if a script hangs.
- **Renaming or deleting a `.http` file:** ReqDeck does not automatically rename or delete the paired `.http.js` file, and shows a reminder in the Rename/Delete dialog so scripts aren't silently orphaned.
