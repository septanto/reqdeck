# Scripting (design)

Goal: pre-request / post-response hooks with real programming power, while keeping
`.http` and `.env` byte-compatible with VS Code REST Client and IntelliJ HTTP Client.

Implementation steps, tests and exit criteria are tracked in `plan.md`.

## Recommendation

**Embed JavaScript with `rquickjs` (QuickJS-NG), in `<file>.http.js` sidecars.**

rquickjs is the only JS engine we evaluated that gives us both JS familiarity and
in-process containment. It has the two controls Boa lacks — a real memory cap and an
interrupt handler — and it keeps the runtime small and buildable with the C toolchain
this repo already uses. The handler stops runaway scripts, but its timing is
best-effort (see the residual risks).

| | rquickjs 0.15 (QuickJS-NG) | Lua (`mlua`) | Boa 0.22 |
|---|---|---|---|
| Build | Vendored C via `cc`; bundled bindings, no libclang | Vendored C via `cc` | Pure Rust |
| Timeout | `Runtime::set_interrupt_handler`, best-effort (checked every 10,000 loop jumps); error is uncatchable | `Lua::set_hook` | **None** in 0.22 |
| Hard memory cap | `Runtime::set_memory_limit` | `Lua::set_memory_limit` | **None** in 0.22 |
| Capability boundary | Fresh realm + JSON-only host boundary; `eval`/`Function` still reachable | Stdlib whitelist; `load` still reachable | Full realm; no limits |
| Language | ES2020 plus later additions | Lua | ES2020 plus later additions except `Array.fromAsync` |
| Stability | rquickjs 0.x; QuickJS-NG active | Lua 5.5 released Dec 2025; `mlua` stable | 0.x; embedder API churn |
| Familiarity for API testing | High | Moderate | High |
| Native JSON / RegExp / template literals | Yes | Host helpers | Yes |

Why not the others:

- **Boa**: no heap cap and no synchronous interrupt in 0.22. `RuntimeLimits` has only
  loop-iteration, recursion, stack, and backtrace limits; `Context::instructions_remaining`
  is `#[cfg(feature = "fuzz")]`. With no heap cap, a single large allocation such as
  `"x".repeat(1 << 30)` is not stopped by any of them, and a worker thread cannot be
  killed safely. In-process Boa would need process isolation to be safe. Rejected.
- **Lua**: the conservative engineering choice (smaller C surface, stable bindings,
  cleanest capability whitelist). It loses only on familiarity. Keep the host
  API engine-neutral so a Lua backend remains possible.
- **Lisp**: no standard embeddable runtime, no audience overlap. Rejected.

### What rquickjs actually guarantees

Measured on rquickjs 0.15 with a 64 MiB memory limit, a 256 KiB stack limit and a 1 s
deadline:

- `Runtime::set_memory_limit(bytes)` — allocation-level cap; crossing it raises OOM.
  `new Array(1e9).fill(1)` raises out-of-memory in about 80 ms and the process survives.
- `Runtime::set_interrupt_handler(Some(Box::new(move || ...)))` — returning `true` raises
  an **uncatchable** exception. `while (true) {}` stops at the deadline and `try/catch`
  cannot swallow it.
- The handler is invoked every 10,000 jumps in the interpreter (`OP_goto` and `OP_if_*`),
  not every 10,000 bytecode operations. Most native calls do not poll it; only the regexp
  engine and a few array and object iteration builtins do.
- `Runtime::set_max_stack_size(bytes)` — deep recursion raises "Maximum call stack size
  exceeded". `set_gc_threshold` is available.
- The regexp engine polls the handler, so a pathological regex stops at the deadline.
- No `fs`/`os`/`require`/`fetch`/`process` in a bare runtime.
- `Runtime` cannot be sent between threads unless the `parallel` feature is on, so it is
  created on the worker thread. `EvalOptions.filename` names the sidecar in error locations.
- Vendored QuickJS-NG, MIT.
- Precedent: Svix runs untrusted webhook transformations on rquickjs and cites exactly
  these two APIs as the reason it moved off Deno. It notes the same caveat that the
  handler runs only periodically.

Residual risks, accepted explicitly:

- **Deadline granularity.** The handler counts jumps, not work, so a loop body with one
  slow native call delays the first check to roughly 5,000 iterations. With a 1 s
  deadline, a loop calling `JSON.parse` on a 400 KB document (about 18 ms per call) was
  not stopped after 30 s, and a loop calling `toString(10)` on a maximum-size BigInt
  (about 3.7 s per call) was not stopped after 15 s. QuickJS-NG caps BigInts at 2^20
  bits, so a single call is bounded; the interval between checks is not. Rejecting
  BigInt literals does not close this, because `JSON.parse` shows the same gap and
  BigInt is reachable without literals. Upstream tracks the BigInt case as
  bellard/quickjs#546. Accepted as a known limitation: the trust prompt is the real
  boundary, the UI offers an immediate **Cancel** button for any in-flight worker, and
  a killable child process remains a later hardening step.
- **A stuck script blocks sending.** `start_request` refuses while a worker is in
  flight, so a runaway script blocks sending until cancelled. The UI offers **Cancel**
  immediately while a request is in flight: it sets the shared `AtomicBool` cancel flag
  and drops the receiver so the user can send again right away. A small `AtomicUsize` cap
  (4) on detached cancelled workers prevents repeatedly cancelling a stuck `JSON.parse`
  loop from accumulating unbounded background threads.
- **Host-function & HTTP cancellation.** Every Rust host callback (`crypto.*`,
  `base64.*`, `res.text()`, `log()`, etc.) checks the deadline and cancel flag at entry
  so tight loops around expensive host calls stop promptly even before QuickJS hits
  10,000 loop jumps. `http::execute_resolved` also checks the cancel flag between body
  read chunks so cancelling a slow download exits immediately.
- **C engine.** A memory-safety bug can crash the process. Process isolation is the later
  defense-in-depth if scripts ever become untrusted-by-default. The JSON-only host
  boundary creates a clean seam for moving execution into a child process later.
- **`eval`/`Function` are always present.** Do not pretend they are removed. The
  boundary is a fresh realm with a narrow, JSON-only host API — not a capability whitelist.

## File format

A **sidecar file per `.http` file**, named `<file>.http.js`:

```text
api/users.http          # untouched, valid REST Client format
api/users.http.js       # Posterman scripts (plain JavaScript, diffable)
```

- `.http` and `.env` stay as they are. No embedded fences, no custom block grammar, and
  no marker in the `.http` file.
- The sidecar is ordinary JavaScript; editors format/lint/highlight it normally.
- Pairing is by filename. No registry, no hidden workspace state.
- The sidecar must be a regular file inside the workspace, not a symlink, at most 1 MiB
  and UTF-8. A sidecar that exists but fails a check blocks the send with an error
  (unless the toolbar **Scripts** toggle is off).
- `// @timeout <ms>` and `// @memory <MiB>` may appear in leading comment lines. The
  value is the single token after the name. They can only lower the defaults: 50–2000 ms
  and 8–64 MiB.
- Requests are addressed by their stable `# @name` id (already supported), never by
  block index or `###` title. Keys under `requests` are those ids; quote names that are
  not valid identifiers (`"create-user"`). Unnamed requests can only use the file-level
  `before`/`after`.
- Diagnostics in the report catch common mistakes:
  - A `requests` key that matches no `# @name` in the file produces a warning.
  - A sidecar that evaluates cleanly without calling `posterman.script(...)` produces a
    warning. Calling `posterman.script(...)` more than once is an error.

```js
// users.http.js — scripts for users.http
// @timeout 1500

posterman.script({
  // Runs for every request in this file, around the per-request hooks.
  before(req, ctx) {
    req.setHeader("Accept", "application/json");
    req.setHeader("X-Request-Id", crypto.uuid());
  },

  after(req, res, ctx) {
    log(`${req.method} ${req.url} -> ${res ? res.status : ctx.error}`);
  },

  requests: {
    login: {
      after(req, res, ctx) {
        expect(res.status).toBe(200);
        const token = res.json().access_token;
        expect(token).toBeType("string");
        vars.set("token", token);          // session overlay, visible to later sends
      },
    },

    create_user: {
      before(req, ctx) {
        req.method = "POST";
        req.setHeader("Authorization", `Bearer ${vars.require("token")}`);
        req.setQuery("source", "posterman");
        req.setJson({ name: "Ada", role: "admin" }); // sets Content-Type: application/json if unset
      },
      after(req, res, ctx) {
        test("returns created user", () => {
          expect(res.status).toBeOneOf([200, 201]);
          expect(res.elapsedMs).toBeLessThan(2000);
          expect(res.json().id).toBeTruthy();
        });
        vars.set("last_user_id", res.json().id);
        ctx.run.created = true;            // shared scratch between before/after
      },
    },
  },
});
```

## Hook lifecycle

For one Send, on a dedicated worker thread:

1. Resolve variables (existing `env::Variables` pipeline, including the session
   overlay). Scripts see **concrete, already-resolved** method/URL/headers/body.
2. If no sidecar plan is attached (no sidecar file or **Scripts** toggle is off), run
   `http::execute_resolved` directly without creating a QuickJS runtime.
3. Otherwise, create a fresh `Runtime` + `Context`, apply limits, install the host API,
   and evaluate the sidecar once. `posterman.script({...})` registers the hook object.
4. Run file `before`, then request `before`.
5. If a hook failed, called `req.abort(msg)`, or the cancel flag is set → stop, return
   the report and error, no network call.
6. Send HTTP (`http::execute_resolved`, matching `http::spawn_resolved` so literal `{{`
   from cached `# @name` responses, literal script variables, or `req.setBody` are
   preserved; checks `cancel` between response body read chunks).
7. If the cancel flag is set, skip `after` hooks and exit. Otherwise run request
   `after`, then file `after`. On HTTP error, `res` is `null` and `ctx.error` holds the
   message.
8. Drop the runtime. The worker sends `ScriptOutcome { response, report, overlay, effective_method, effective_url }`
   to the UI thread, which verifies the workspace and selected environment still match
   the send snapshot, applies the overlay writes, updates `env_names`, attaches the
   report, and updates the status line.

The whole sequence lives inside one `Context::with(...)` on a thread named
`posterman-script` with an explicit 8 MiB stack, so `ctx.run` and top-level script state
survive across the HTTP call without `Persistent` handles. The deadline is reset before
each hook; the budget is per hook, not per send. Hooks are synchronous: an `async` hook
function is rejected with a clear error and promise jobs are not run.

Semantics that matter:

- **Variables are resolved before scripts.** `before` hooks need concrete, already-expanded
  URLs, headers, and bodies (for example, to compute HMAC signatures over the real body).
  `vars.set` in `before` is visible to later hooks in the same send (once that hook
  finishes without error) and to subsequent sends, not to the current request's
  already-expanded `{{...}}` placeholders. To change the current request, mutate `req`
  directly. `vars.get` / `vars.require` expand variable values using the same snapshot
  (including cached `# @name` response references) so file `@var` bindings referencing
  prior responses resolve cleanly.
- **Per-hook transactional staging for `vars`:** each hook writes into a hook-local
  staging buffer (so `vars.get` inside the same hook sees its own writes). If the hook
  finishes without throwing, its writes commit to the worker's working variable map and
  to the outgoing `Vec<OverlayOp>`. If the hook throws, its staged writes are discarded.
- **Overlay precedence & literal insertion:** script-set variables rank above
  `env/*.env`, `.env.local`, and process env, and below file `@var`s:
  `file @var → script overlay → env/*.env → .env.local → process`.
  Overlay values are inserted **literally** and never re-expanded for `{{...}}`
  placeholders (preventing template injection when storing API response strings). If a
  script sets a variable whose name is shadowed by a file `@var` in the active `.http`
  file, the report / **Session (N)** popover surfaces a hint so the shadowing is never
  silent.
- **Overlay lifetime:** cleared in every place `cached_responses` is cleared (workspace
  open, environment switch, or file/folder rename/delete that invalidates the selected
  environment), and capped at 64 entries and 1 MiB. Applying or clearing overlay entries
  refreshes `Workspace::env_names` so editor placeholder highlighting stays accurate.
- **`before` mutations:** may mutate method, URL (including query parameters via
  `setQuery`/`removeQuery`), headers (including duplicates), and body. `req.method`,
  `req.url`, and `req.body` all support direct assignment as well as explicit setters
  (`setBody`/`setJson`, where `setJson` sets `Content-Type: application/json` if no
  `Content-Type` header is already present). `req.headers` is a frozen lowercase snapshot
  so accidental `req.headers["X"] = "Y"` fails loudly instead of silently doing nothing;
  header mutations go through `setHeader`, `addHeader`, and `removeHeader`, and unknown
  property writes on `req` fail loudly.
- **`res` is read-only.** The displayed response, the raw bytes, and the `ResponseCache`
  entry are one thing; scripts cannot create a second version of it.
- **Assertions and `test(name, fn)`:**
  - Bare `expect(...)` throws an `AssertionError` on failure, aborting the rest of that
    hook and recording the failure in the hook report.
  - `test(name, fn)` runs a named check, catches any `AssertionError` (or runtime error)
    for that check, records its pass/fail status under `name` in the hook report, and
    allows subsequent `test(...)` blocks in the same hook to keep running.
- **Error visibility:** a `before` error aborts the send with no network call,
  auto-selects the **Scripts** tab (showing any logs before the error and the jumpable
  `file:line`), and is retained in `PanelResponseCache` (and while viewing the paired
  `.http.js` sidecar) so clicking a jump link never wipes the error report. An `after`
  error never hides the HTTP response; it stays on the active response tab and shows a
  failure badge on **Scripts**.

Later hooks (the format already allows them): file-level `setup`/`teardown`, `onError`
with a bounded `{ retry: true, delayMs: 200 }` return, and `resolve(name)` for dynamic
variables.

## Host API

| Namespace | Surface |
|---|---|
| `req` | `method`, `url`, `headers` (frozen, lowercased), `body`, `json()`, `header(name)`, `allHeaders(name)`, `setHeader`, `addHeader`, `removeHeader`, `query(name)`, `setQuery(name, value)`, `removeQuery(name)`, `setBody`, `setJson`, `abort(msg)` |
| `res` | `status`, `reason`, `url`, `elapsedMs`, `headers` (frozen, lowercased), `header(name)`, `text()`, `json()`, `truncated` |
| `vars` | `get`, `require` (throws if missing), `set` (session overlay), `unset` |
| `test` / `expect` | `test(name, fn)`, `expect` (with `.not`): `toBe`, `toEqual`, `toContain`, `toMatch`, `toBeTruthy`, `toHaveKey`, `toHaveLength`, `toBeOneOf`, `toBeType`, `toBeGreaterThan`, `toBeLessThan` |
| helpers | `log`, `console` (`log`/`warn`/`error`), `fail`, `crypto.uuid`, `crypto.sha256`, `crypto.hmacSha256`, `base64.encode/decode`, `url.encode/decode`, `now` |
| `ctx` | `run` (per-send scratch object), `file`, `requestId`, `requestName`, `env`, `error` |
| `posterman` | `script(...)`, `version` |

- JSON and RegExp are the language built-ins; no host `json` namespace. QuickJS does not
  include `URL`/`URLSearchParams`, so `req.query`/`setQuery`/`removeQuery` are backed by
  Rust's `reqwest::Url`.
- `req.json()` / `res.json()` parse lazily and cache. `req.setJson(val)` serializes JSON
  and sets `Content-Type: application/json` if no `Content-Type` header is already set.
  `res.text()` is an accessor: a 16 MiB body is not copied into the JS heap unless the
  script reads it. The script-visible body is capped at 8 MiB with a `res.truncated` flag
  so the runtime stays inside its memory budget.
- Headers are lowercased for lookup; `addHeader`/`allHeaders` preserve duplicates
  (`Set-Cookie`).
- Every host function checks deadline/cancellation on entry and validates its arguments;
  variable names go through `env::is_valid_name`.
- Scripts cannot make network calls. If that is added later, cap it at 5 calls per hook,
  run it through the same limits, and require an opt-in directive.

## Sandboxing and trust

Scripts are code execution, so treat them like it:

- **Fresh runtime per send.** New `Runtime` + `Context`; no state leaks between requests
  except explicit `vars`. Requests without a sidecar do not instantiate a runtime at all.
- **Limits:** `set_memory_limit(64 MiB)`, `set_max_stack_size(256 KiB)`, 2 s deadline via
  `set_interrupt_handler` plus an `AtomicBool` cancellation flag. The handler returns
  `true`, raising an uncatchable exception — `try/catch` cannot swallow it. The deadline
  is best-effort; see the residual risks.
- **Worker stack:** QuickJS derives its stack limit from the stack top when the runtime
  is created and has no safety margin. Windows gives threads 1 MiB by default, so the
  worker thread gets an explicit 8 MiB stack.
- **Allocator footgun:** `set_memory_limit` is a no-op when rquickjs is built with
  `rust-alloc` (or the deprecated `allocator`) because a custom allocator replaces the
  one QuickJS caps. Keep the default features (`std` only) and never enable those.
- **No module system:** do not enable `loader`/`dyn-load`; no `import`, `require`,
  `os`, `std`, `process`, `fetch`, or filesystem access. The only capabilities are the
  host functions above.
- **JSON boundary, not object sharing.** Build `req`/`res`/`ctx` from JSON and read
  results back as JSON; lazy accessors call host functions that return plain strings.
  Never hand Rust objects or userdata to JavaScript, so prototype pollution cannot reach
  host code. Optionally freeze intrinsics in the prelude
  (`Object.freeze(Object.prototype)`) as hardening, accepting that it breaks
  monkey-patching.
- **Workspace trust:** scripts run only after an explicit one-time "Trust scripts in this
  workspace?" prompt naming the workspace path and sidecar file, with a **View script**
  action (so the user never trusts blind) and three choices: **Trust scripts**, **Send
  without scripts**, **Cancel**. Store the decision in the existing user-local
  `StateStore` (`state.json`), as an optional field so existing files load unchanged, and
  never inside the workspace, preserving the "zero hidden `.posterman` state" guarantee.
  Offer **Revoke script trust** in the workspace menu so trust is reversible without
  editing `state.json`.
- **Never on open:** scripts run only on Send. Never evaluate or parse JS when opening a
  file; indicate sidecar presence via a cheap file-existence check in the editor header,
  with a compact **Scripts** toggle and an immediate **Cancel** button for in-flight
  workers.
- **Secret masking is best-effort.** Log lines replace exact occurrences (longest-first,
  four characters or longer) on the Rust side for:
  1. All values loaded from `.env.local`,
  2. Process environment values that were actually accessed during variable resolution or
     `vars.get`/`vars.require`, or whose variable name matches secret patterns
     (`*SECRET*`, `*TOKEN*`, `*KEY*`, `*PASS*`, `*AUTH*`, `*CREDENTIAL*`), and
  3. Script-set variables (`ScriptVars`) whose variable name matches those same secret
     patterns (so `vars.set("token", ...)` does not leak unmasked in later `log()` calls).
  Avoiding blind masking of unrelated shell variables (`USER`, `TERM`, `LANG`, `true`,
  etc.) keeps ordinary log output readable. A script can still transform a value before
  logging it or send it out in a request.
- **Errors** carry `file:line` via `EvalOptions.filename` (workspace-relative POSIX
  path), never abort the app, and do not mutate the response cache. `after` errors still
  show the response.

## Integration points

New module in core, split cleanly so pure-Rust types/discovery/overlay always compile
and test without a C toolchain, while only the QuickJS runtime backend is feature-gated:

```text
crates/posterman-core/src/script/
  mod.rs       # Engine-neutral types (ScriptPlan, ScriptLimits, HookReport, ScriptVars,
               # OverlayOp) + #[cfg(feature = "scripting")] spawn / pipeline
  discover.rs  # Pure-Rust sidecar resolution, limit directives (always compiled)
  js.rs        # #[cfg(feature = "scripting")] Runtime setup, limits, interrupt, errors
  api.rs       # #[cfg(feature = "scripting")] JSON boundary and host functions
  prelude.js   # console/test/expect/lazy accessors, embedded via include_str!
```

- `posterman-core/Cargo.toml`: gate `rquickjs` (`version = "0.15"`, `default-features = false`,
  `features = ["std"]`) **and** script-only helper crates (`sha2`, `hmac`, `base64`,
  `percent-encoding`, `uuid` — matching existing major versions in `Cargo.lock`) as
  optional dependencies behind `scripting = [...]`. `posterman-egui` enables `scripting`.
  Keeping `ScriptPlan`, `HookReport`, `ScriptVars`, `discover`, and `ResponseTab::Scripts`
  always compiled avoids `#[cfg]` sprawl in `workspace.rs`, `env.rs`, `response.rs`, and
  `state.rs`.
- Keep `http::spawn` / `http::spawn_resolved` intact and add `pub(crate) fn execute_resolved`
  (accepting `&AtomicBool` cancel flag, `reject_placeholders = false`) so the script
  pipeline can call it between hooks (and bypass QuickJS completely when no sidecar is
  attached) without breaking literal `{{` from cached responses or script variables.
- `workspace::prepare_request_with` stays the single place that resolves variables; it
  accepts whether to load scripts and attaches `ScriptPlan { source, path, limits }` to
  `PreparedRequest` when enabled. **The plan carries source text, not a live `Runtime`**
  — the runtime is `!Send` by default and must be created inside the worker. Sidecar path
  checks use a read-only no-symlink helper in `fs_safe.rs` (`resolve_regular_no_symlinks`).
- In `app.rs`, use `script::spawn(prepared, cancel, …)`. It sends
  `ScriptOutcome { response, report, overlay, effective_method, effective_url }` over the
  channel; `InFlightRequest` stores the receiver and `cancel: Arc<AtomicBool>`.
- `Workspace` owns the script overlay and clears it alongside `cached_responses` via a
  shared `clear_session_state()` helper (called in `open`, `set_environment`, and env
  invalidation during file/dir rename/delete). `env::Variables` accepts the overlay as a
  literal (non-expanded) layer between file `@var`s and the selected environment file;
  `known_names` and `Workspace::reload_env_names` include overlay keys.
- Reuse `ResponseCache` for `@name` results, unchanged.
- UI:
  - A **Scripts** tab in the response pane (logs, named `test()` checks, assertions,
    duration, warnings, hook errors with click-to-jump via `pending_raw_jump`), remaining
    accessible even when `response` is `None`, auto-selected on `before` errors/aborts,
    preserved in `PanelResponseCache`, and kept visible while editing the paired
    `.http.js` sidecar.
  - A 1-click `.http` ↔ `.http.js` switch pill in the editor header bar (shows sidecar
    attachment, trust/enabled state on `.http` files without parsing or running JS, and
    jumps back from `.http.js`), plus a **Re-run `<request>`** (`Ctrl+Enter`) action while
    editing `.http.js` that autosaves the script and re-runs the paired `.http` file's
    last-active request in place.
  - A unified **Session (N)** toolbar popover replacing **Cached (N)** with two sections
    (**Script variables** and **Cached responses**) and a single **Clear all** button
    (masking secret-named script vars by default, with click-to-reveal for non-secrets
    and a shadowing hint when a file `@var` overrides a key).
  - A compact **Scripts** toggle, a **Revoke script trust** item in the workspace menu,
    an immediate **Cancel** button while a request is in flight, and a notice in
    Rename/Delete dialogs when a `.http` file has a paired `.http.js` sidecar.

## Compatibility checklist

- `.http` files are never rewritten to add scripts and need no marker in this version.
- Sidecars are ordinary `.js` files: highlighting, formatting, grep, git, and LLM
  assistance all work; other HTTP clients never read them.
- No `.posterman` directory, no lockfile, no database. Losing the app loses nothing but
  the trust decision, which is re-prompted.

## Later, not in this version

- `req.mock({ status, headers, body })` for running scripts without a network call.
- An explicit `# @script ./scripts/users.js` override, as a plain comment other clients
  ignore.
- Workspace-level shared hooks or workspace-confined helper includes (or a restricted
  loader resolver).
- Network calls from scripts.
- `vars.persist` into `.env.local`, only with a per-workspace opt-in and a check that the
  file is gitignored.
- `vars.all()`, response mutation and `res.commit()`.
- A killable child process for scripts.
- A second engine, such as Lua.

## Implementation

`plan.md` has the step-by-step tasks, tests and exit criteria for each milestone:

1. Build gate: the engine builds on Linux, Windows (MinGW cross-build, plus MSVC if
   enabled), and Nix.
2. Bounded runtime: limits, interrupt handler, cancellation flag, and error locations.
3. Sidecar discovery and limit directives.
4. Hook pipeline, host API, `test()`/`expect()`, and literal variable overlay.
5. App integration: trust prompt (with script preview/view) + revocation, Scripts tab
   (preserved in `PanelResponseCache` and while editing `.http.js`), `.http` ↔ `.http.js`
   header pill + in-place re-run from `.http.js`, unified **Session (N)** popover, and
   Cancel.
6. Docs, example and polish.

Test matrix (must pass before shipping):

- `while (true) {}` stops within 50 ms of the deadline with an error that cannot be caught.
- `new Array(1e9).fill(1)` fails with OOM, process stays alive.
- Deep recursion hits the stack limit without crashing.
- A pathological regex is interrupted.
- Setting the cancel flag interrupts a running hook, host-callback loop, or slow HTTP
  body read, and detached workers are capped.
- `typeof process`, `typeof require`, `typeof fetch`, `typeof os` are all `"undefined"`.
- `vars` writes are applied only after a successful hook, never re-expanded for `{{...}}`,
  and ignored if workspace or environment changed while the request was in flight.
- `.env.local` secrets, referenced/secret-named process env vars, and secret-named
  script variables are masked in logs without mangling ordinary shell values.
- Cross-build `x86_64-pc-windows-gnu` succeeds (C toolchain, bundled bindings).
- A loop with a slow native call is recorded as a known limitation with a test that
  documents it.

## Open questions

- Override the trust prompt for CI/CLI with `POSTERMAN_TRUST_SCRIPTS=1`? Decide when the
  CLI runner exists.
- For the later network and persist features, per-file directives only, or also a
  workspace policy file?
- Should the script-visible response body cap be configurable per file? (Fixed at 8 MiB
  in this version.)
- Should a sidecar be able to split hooks across helper files or share a workspace-root
  hook file?

Closed: hooks are synchronous only; `res` is read-only; `// @timeout` and `// @memory`
can only lower the defaults; `vars.persist` and `vars.all()` are out; overlay values are
inserted literally without template re-expansion.
