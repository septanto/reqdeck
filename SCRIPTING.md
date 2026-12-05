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
  boundary, the UI lets the user stop waiting on a stuck worker, and a killable child
  process remains a later hardening step.
- **A stuck script blocks sending.** `start_request` refuses while a worker is in
  flight, so a runaway script blocks every send until the app restarts. The UI must
  offer **Stop waiting**.
- **C engine.** A memory-safety bug can crash the process. Process isolation is the later
  defense-in-depth if scripts ever become untrusted-by-default.
- **`eval`/`Function` are always present.** Do not pretend they are removed. The
  boundary is a fresh realm with a narrow, JSON-only host API — not a capability whitelist.

## File format

A **sidecar file per `.http` file**, named `<file>.http.js`:

```
api/users.http          # untouched, valid REST Client format
api/users.http.js       # Posterman scripts (plain JavaScript, diffable)
```

- `.http` and `.env` stay as they are. No embedded fences, no custom block grammar, and
  no marker in the `.http` file.
- The sidecar is ordinary JavaScript; editors format/lint/highlight it normally.
- Pairing is by filename. No registry, no hidden workspace state.
- The sidecar must be a regular file inside the workspace, not a symlink, at most 1 MiB
  and UTF-8. A sidecar that exists but fails a check blocks the send with an error.
- `// @timeout <ms>` and `// @memory <MiB>` may appear in leading comment lines. The
  value is the single token after the name. They can only lower the defaults: 50–2000 ms
  and 8–64 MiB.
- Requests are addressed by their stable `# @name` id (already supported), never by
  block index or `###` title. Keys under `requests` are those ids; quote names that are
  not valid identifiers (`"create-user"`). Unnamed requests can only use the file-level
  `before`/`after`.
- A `requests` key that matches no `# @name` in the file produces a warning in the
  report, to catch typos.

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
        req.setHeader("Content-Type", "application/json");
        req.setHeader("Authorization", `Bearer ${vars.require("token")}`);
        req.setJson({ name: "Ada", role: "admin" });
      },
      after(req, res, ctx) {
        expect(res.status).toBeOneOf([200, 201]);
        vars.set("last_user_id", res.json().id);
        ctx.run.created = true;            // shared scratch between before/after
      },
    },
  },
});
```

## Hook lifecycle

For one Send, on a dedicated worker thread:

1. Resolve variables (existing `env::Variables` pipeline). Scripts see **concrete,
   already-resolved** method/URL/headers/body.
2. Create a fresh `Runtime` + `Context`, apply limits, install the host API, and evaluate
   the sidecar once. `posterman.script({...})` registers the hook object.
3. Run file `before`, then request `before`.
4. If a hook called `req.abort(msg)` → stop, show the error, no network.
5. Send HTTP (existing `http::execute`, unchanged).
6. Run request `after`, then file `after`. On HTTP error, `res` is `null` and
   `ctx.error` holds the message.
7. Drop the runtime. The worker sends `ScriptOutcome { response, report, overlay }` to
   the UI thread, which applies the overlay writes, attaches the report and updates the
   status line.

The whole sequence lives inside one `Context::with(...)` on a thread named
`posterman-script` with an explicit 8 MiB stack, so `ctx.run` and top-level script state
survive across the HTTP call without `Persistent` handles. The deadline is reset before
each hook; the budget is per hook, not per send. Hooks are synchronous: an `async` hook
function is rejected with a clear error and promise jobs are not run.

Semantics that matter:

- Variables are resolved **before** scripts. `vars.set` in `before` is visible to
  subsequent sends (only one request runs at a time, so the UI has applied the result
  before the next Send), not to the current request's `{{...}}` placeholders. To change
  the current request, mutate it directly.
- The overlay ranks above `env/*.env` and `.env.local` and below file `@var`s, so a token
  captured at runtime beats a stale value in an env file. It is cleared when the
  workspace or selected environment changes, like the named-response cache, and is capped
  at 64 entries and 1 MiB.
- `before` may mutate method, URL, headers (including duplicates), and body.
- `res` is read-only. The displayed response, the raw bytes and the `ResponseCache` entry
  are one thing; scripts cannot create a second version of it.
- Assertion failure throws an `AssertionError`, which is recorded in the hook report; the
  response is still displayed. (A `soft` mode that collects all failures is V2.)
- A hook's `vars` writes are applied only if that hook finished without an error.
- A `before` error aborts the send. An `after` error never hides the response.

Later hooks (the format already allows them): file-level `setup`/`teardown`, `onError` with a
bounded `{ retry: true, delayMs: 200 }` return, and `resolve(name)` for dynamic variables.

## Host API

| Namespace | Surface |
|---|---|
| `req` | `method`, `url`, `headers` (lowercased), `body`, `json()`, `header(name)`, `allHeaders(name)`, `setHeader`, `addHeader`, `removeHeader`, `setBody`, `setJson`, `abort(msg)` |
| `res` | `status`, `reason`, `url`, `elapsedMs`, `headers` (lowercased), `header(name)`, `text()`, `json()`, `truncated` |
| `vars` | `get`, `require` (throws if missing), `set` (session overlay), `unset` |
| `expect` | `toBe`, `toEqual`, `toContain`, `toMatch`, `toBeTruthy`, `toHaveKey`, `toBeOneOf`, `toBeType` |
| helpers | `log`, `console` (`log`/`warn`/`error`), `fail`, `crypto.uuid`, `crypto.sha256`, `crypto.hmacSha256`, `base64.encode/decode`, `url.encode/decode`, `now` |
| `ctx` | `run` (per-send scratch object), `file`, `requestId`, `requestName`, `env`, `error` |
| `posterman` | `script(...)`, `version` |

- JSON and RegExp are the language built-ins; no host `json` namespace.
- `req.json()` / `res.json()` parse lazily and cache. `res.text()` is an accessor: a
  16 MiB body is not copied into the JS heap unless the script reads it. The
  script-visible body is capped at 8 MiB with a `res.truncated` flag so the runtime stays
  inside its memory budget.
- Headers are lowercased for lookup; `addHeader`/`allHeaders` preserve duplicates
  (`Set-Cookie`).
- Every host function validates its arguments; variable names go through
  `env::is_valid_name`.
- Scripts cannot make network calls. If that is added later, cap it at 5 calls per hook,
  run it through the same limits, and require an opt-in directive.

## Sandboxing and trust

Scripts are code execution, so treat them like it:

- **Fresh runtime per send.** New `Runtime` + `Context`; no state leaks between requests
  except explicit `vars`.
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
  workspace?" prompt with three choices: **Trust scripts**, **Send without scripts**,
  **Cancel**. Store the decision in the existing user-local `StateStore` (`state.json`),
  as an optional field so existing files load unchanged, and never inside the workspace,
  preserving the "zero hidden `.posterman` state" guarantee.
- **Never on open:** scripts run only on Send, with a visible per-card badge, a toolbar
  **Scripts** checkbox, and **Stop waiting** for a stuck worker.
- **Secret masking is best-effort.** Log lines replace exact occurrences of values from
  `.env.local` and the process environment (four characters or longer) on the Rust side.
  A script can still transform a value before logging it or send it out in a request.
- **Errors** carry `file:line` via `EvalOptions.filename`, never abort the app, and do
  not mutate the response cache. `after` errors still show the response.

## Integration points

New module in core, feature-gated so core still builds without a C toolchain:

```
crates/posterman-core/src/script/
  mod.rs       # ScriptSet, ScriptPlan, HookReport, execution pipeline
  discover.rs  # sidecar resolution, limit directives
  js.rs        # Runtime setup, limits, interrupt handler, error mapping
  api.rs       # JSON boundary and host functions
  prelude.js   # console/expect/lazy accessors, embedded via include_str!
```

- `posterman-core/Cargo.toml`:
  `rquickjs = { version = "0.15", optional = true, default-features = false, features = ["std"] }`,
  feature `scripting = ["dep:rquickjs"]`. `posterman-egui` enables it by default.
- Make `http::execute` `pub(crate)` (or expose `http::send_blocking`) so the script
  pipeline can call it between hooks.
- `workspace::prepare_request_with` stays the single place that resolves variables; it
  also loads the sidecar and attaches a `ScriptPlan { source, path, limits }` to
  `PreparedRequest`. **The plan carries source text, not a live `Runtime`** — the
  runtime is `!Send` by default and must be created inside the worker. Sidecar path
  checks reuse a read-only variant of `file_ops::checked_path`.
- Replace `http::spawn(prepared.request, …)` in `app.rs` with `script::spawn(prepared, …)`.
  It sends `ScriptOutcome { response: Result<HttpResponse>, report: HookReport, overlay: Vec<OverlayOp> }`
  over the channel; `InFlightRequest` stores that receiver.
- `Workspace` owns the overlay and clears it in `open` and `set_environment`, next to
  `cached_responses`. `env::Variables::from_layers` gains the overlay between file
  variables and the selected environment file; `known_names` is updated to match.
- Reuse `ResponseCache` for `@name` results, unchanged.
- UI: a **Scripts** tab in the response pane (logs, assertions, duration, hook errors
  with jump-to-line), a script badge on cards that have hooks, a **Vars (N)** popover
  next to **Cached (N)**, and **Stop waiting** for a stuck worker.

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
- Network calls from scripts.
- Workspace-confined helper includes (or a restricted loader resolver).
- `vars.persist` into `.env.local`, only with a per-workspace opt-in and a check that the
  file is gitignored.
- `vars.all()`, response mutation and `res.commit()`.
- A killable child process for scripts.
- A second engine, such as Lua.

## Implementation

`plan.md` has the step-by-step tasks, tests and exit criteria for each milestone:

1. Build gate: the engine builds on Linux, Windows and the MinGW cross-build.
2. Bounded runtime: limits, interrupt handler and error locations.
3. Sidecar discovery and limit directives.
4. Hook pipeline, host API and the variable overlay.
5. App integration: trust prompt, Scripts tab, badge, variables popover, Stop waiting.
6. Docs, example and polish.

Test matrix (must pass before shipping):

- `while (true) {}` stops within 50 ms of the deadline with an error that cannot be caught.
- `new Array(1e9).fill(1)` fails with OOM, process stays alive.
- Deep recursion hits the stack limit without crashing.
- A pathological regex is interrupted.
- `typeof process`, `typeof require`, `typeof fetch`, `typeof os` are all `"undefined"`.
- `vars` writes are applied only after a successful hook; secrets are masked in logs when
  a value is logged unchanged.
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
- Should a sidecar be able to split hooks across helper files?

Closed: hooks are synchronous only; `res` is read-only; `// @timeout` and `// @memory`
can only lower the defaults; `vars.persist` and `vars.all()` are out.
