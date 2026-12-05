# Scripting implementation plan

Step-by-step plan for adding pre-request and post-response scripts to Posterman, as
designed in `SCRIPTING.md`. Each milestone is one pull request that builds, passes
`cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`,
and can be merged on its own.

## Decisions this plan assumes

The review of `SCRIPTING.md` led to these changes. `SCRIPTING.md` still has the
original wording and should be updated to match (Milestone 5).

- **Timeout is best-effort.** QuickJS checks the deadline only every 10,000 loop jumps,
  so a loop body with one slow native call (about 18 ms for `JSON.parse` of 400 KB)
  delays the first check to roughly 5,000 iterations. The UI must let the user stop
  waiting on a stuck script. A killable child process is the only hard stop and stays
  a later item.
- **Script-set variables** rank above `env/*.env` and `.env.local` and below file
  `@var`s. They are cleared whenever the named-response cache is cleared.
- **Cut from the first version:** `vars.persist`, response mutation (`res.commit()`),
  `vars.all()`, `req.mock`, the `# @script` directive, and any network call from a script.
- **`// @timeout` and `// @memory`** can only lower the defaults.
- **Hook names** are `before` and `after` at both file and request scope.
- **Secret masking in logs** is best-effort: exact values from `.env.local` and the
  process environment are replaced when a log line is written.

## Ground rules

Keep the guarantees in `README.md` intact throughout:

- `.http` and `.env` files are never rewritten to add scripts.
- No state is written inside the workspace. The trust decision goes to the existing
  user-local `state.json`.
- `posterman-core` stays UI-agnostic and builds without a C toolchain when the
  `scripting` feature is off.
- Every script-visible size is bounded, and errors never print secret values.

## Target shape

```text
api/users.http        # unchanged, valid for VS Code REST Client and IntelliJ
api/users.http.js     # sidecar with the scripts
```

```js
// api/users.http.js
// @timeout 1500
posterman.script({
  before(req, ctx) {                 // every request in users.http
    req.setHeader("Accept", "application/json");
  },
  after(req, res, ctx) {
    log(`${req.method} ${req.url} -> ${res ? res.status : ctx.error}`);
  },
  requests: {
    login: {                         // the request's `# @name`
      after(req, res, ctx) {
        expect(res.status).toBe(200);
        vars.set("token", res.json().access_token);
      },
    },
    create_user: {
      before(req, ctx) {
        req.setHeader("Authorization", `Bearer ${vars.require("token")}`);
      },
    },
  },
});
```

| Milestone | Delivers | Main files |
|---|---|---|
| 0 | The engine builds everywhere | `Cargo.toml` files |
| 1 | Bounded JavaScript runtime | `script/js.rs` |
| 2 | Sidecar discovery and limits | `script/discover.rs`, `workspace.rs` |
| 3 | Hook pipeline and host API | `script/mod.rs`, `api.rs`, `prelude.js`, `env.rs` |
| 4 | App integration and trust prompt | `app.rs`, `response.rs`, `cards.rs`, `state.rs` |
| 5 | Docs, example, polish | `README.md`, `examples/`, `SCRIPTING.md` |

## Milestone 0: build gate

Goal: prove the engine builds on every target before writing any script code.

- [ ] Add the dependency to `crates/posterman-core/Cargo.toml`:

      ```toml
      [features]
      scripting = ["dep:rquickjs"]

      [dependencies]
      rquickjs = { version = "0.15", optional = true, default-features = false, features = ["std"] }
      ```

      Do not enable the `rust-alloc` or `allocator` features; they turn the memory
      limit into a no-op.
- [ ] Enable the feature from `crates/posterman-egui/Cargo.toml` for both the normal
      and the dev dependency on `posterman-core`.
- [ ] Add an empty `crates/posterman-core/src/script/mod.rs` behind
      `#[cfg(feature = "scripting")]` in `lib.rs`, with one test that creates a
      runtime and evaluates `1 + 1`.
- [ ] Run `cargo build --workspace` and commit the updated `Cargo.lock`. Treat later
      rquickjs upgrades as deliberate changes, because its 0.x API breaks between
      minor versions.
- [ ] Confirm `cargo check -p posterman-core --locked` still builds without compiling
      rquickjs, so core needs no C toolchain when the feature is off.
- [ ] Run `nix build`. No flake change should be needed: nixpkgs' `buildRustPackage`
      uses the standard build environment, which includes a C compiler.
- [ ] Push and confirm all three CI jobs pass: Linux, Windows (MSVC) and the MinGW
      cross-build. rquickjs ships pre-generated bindings for all three targets, and
      `scripts/build-windows.sh` already requires MinGW.

Done when: all CI jobs pass and the release binary grows by about 2 MB.

## Milestone 1: bounded runtime

Goal: a reusable runtime setup with limits and error reporting, with no hooks yet.

New file `crates/posterman-core/src/script/js.rs`:

- [ ] `fn runtime(limits: Limits, cancel: Arc<AtomicBool>) -> Result<(Runtime, Context)>`
      creates the runtime, sets `set_memory_limit`, `set_max_stack_size` and
      `set_interrupt_handler`. The interrupt closure returns `true` when the deadline
      has passed or `cancel` is set.
- [ ] Default limits: 64 MiB memory, 256 KiB script stack, 2 s per hook.
- [ ] Map JavaScript exceptions to a `ScriptError` with a kind (`Syntax`, `Runtime`,
      `Timeout`, `OutOfMemory`, `StackOverflow`), a message and a `file:line`
      location. Pass the sidecar path through `EvalOptions.filename` so locations
      name the file.
- [ ] Document the deadline granularity in a comment on the timeout error kind, and
      word the `Timeout` message to say the hook ran past its limit.
- [ ] Copy the checks from the sandbox test program
      (`/tmp/opencode/engine-bench/rquickjs/src/bin/limits.rs`, not in the repo)
      into unit tests here.
- [ ] Add one slow test marked `#[ignore]` for the slow-body loop, so the limitation
      stays visible without slowing down `cargo test`.

Tests that must pass:

- `while (true) {}` stops within 50 ms of the deadline and `try/catch` cannot swallow it.
- `new Array(1e9).fill(1)` raises out-of-memory and the process survives.
- Deep recursion raises a stack-overflow error.
- `/(a+)+$/.test("a".repeat(40) + "b")` stops at the deadline.
- `typeof process`, `require`, `fetch`, `os` and `std` are all `"undefined"`.

Done when: these tests pass and the error type carries a location.

## Milestone 2: sidecar discovery

Goal: find the sidecar for a request and read its limits, without running anything.

New file `crates/posterman-core/src/script/discover.rs`:

- [ ] `fn sidecar_path(http_path: &Path) -> PathBuf` maps `users.http` to
      `users.http.js` in the same folder.
- [ ] `fn load(root, http_path) -> Result<Option<ScriptPlan>>` reads the sidecar when
      it exists. A missing sidecar is not an error. A sidecar that exists but fails a
      check is an error, so a bad script blocks the send before any network access.
- [ ] Checks: the path is inside the workspace with no symlinks (expose a read-only
      variant of `file_ops::checked_path`), it is a regular file of at most 1 MiB,
      and it is UTF-8.
- [ ] Parse `// @timeout <ms>` and `// @memory <MiB>` from leading comment lines. Take
      the value as the single token after the name and ignore anything else on the
      line. Clamp timeout to 50–2000 ms and memory to 8–64 MiB.
- [ ] `ScriptPlan { path, source, limits }` is attached to `PreparedRequest` in
      `workspace.rs`. The plan carries source text only; the runtime is created later
      on the worker thread, because rquickjs' `Runtime` cannot be sent between threads
      by default.
- [ ] `prepare_request_with` loads the plan after resolving variables, so it remains
      the single place that prepares a request.
- [ ] No change is needed for the explorer: the sidecar already shows up in the tree
      and opens in Raw view as plain text.

Tests: mapping, missing sidecar, oversize file, non-UTF-8 file, symlinked sidecar,
directive parsing with trailing comments, and clamping in both directions.

Done when: a request with a sidecar gets a plan and one without gets none.

## Milestone 3: hook pipeline and host API

Goal: scripts run around the real request, entirely in `posterman-core`.

Pipeline, in `crates/posterman-core/src/script/mod.rs`:

- [ ] `pub fn spawn(prepared: PreparedRequest, on_done) -> Result<Receiver<ScriptOutcome>>`
      replaces `http::spawn`. It starts a thread named `posterman-script` with an
      explicit 8 MiB stack, because Windows gives threads 1 MiB by default and
      QuickJS relies on real stack behind its limit.
- [ ] Make `http::execute` `pub(crate)` so the pipeline can call it between hooks.
      Its behavior does not change.
- [ ] Inside one `Context::with` on that thread: create the runtime, evaluate the
      sidecar, let `posterman.script({...})` register the hooks, run file `before`,
      then request `before`, send, run request `after`, then file `after`.
- [ ] A `before` error or `req.abort(msg)` stops the send and produces no network call.
- [ ] When the HTTP call fails, `res` is `null` and `ctx.error` holds the message.
      An `after` error is recorded and never hides the response.
- [ ] Reject `async` hook functions with a clear error. Promise jobs are not run.
- [ ] Reset the deadline before each hook.
- [ ] `ScriptOutcome { response: Result<HttpResponse>, report: HookReport, overlay: Vec<OverlayOp> }`
      is sent over the channel. Overlay writes made by a hook are applied only if
      that hook finished without an error.
- [ ] Report a warning when `requests` contains an id that no `# @name` in the file
      matches, to catch typos.

Host API, in `crates/posterman-core/src/script/api.rs` and `prelude.js`:

- [ ] `req`: `method`, `url`, `headers`, `body`, `header(name)`, `allHeaders(name)`,
      `setHeader`, `addHeader`, `removeHeader`, `setBody`, `setJson`, `abort(msg)`.
- [ ] `res` (read-only): `status`, `reason`, `url`, `elapsedMs`, `headers`,
      `header(name)`, `text()`, `json()`, `truncated`. Body access is lazy through a
      host function and capped at 8 MiB.
- [ ] `vars`: `get`, `require`, `set`, `unset`.
- [ ] `expect`: `toBe`, `toEqual`, `toContain`, `toMatch`, `toBeTruthy`, `toHaveKey`,
      `toBeOneOf`, `toBeType`.
- [ ] Helpers: `log`, `console.log/warn/error`, `fail`, `crypto.uuid`,
      `crypto.sha256`, `crypto.hmacSha256`, `base64.encode/decode`,
      `url.encode/decode`, `now`. Add `sha2`, `hmac`, `base64`, `percent-encoding`
      and a UUID crate as dependencies.
- [ ] `ctx`: `run` (per-send scratch object), `file`, `requestId`, `requestName`,
      `env`, `error`.
- [ ] Cross the boundary as JSON only: build inputs with `json_parse` and read
      results back with `json_stringify`. Every host function validates its
      arguments, including variable names through `env::is_valid_name`.
- [ ] Cap logs at 256 entries and 64 KiB. Mask secret values on the Rust side when a
      line is written, skipping values shorter than four characters so ordinary
      output is not mangled.

Script-set variables:

- [ ] Add an overlay map to `Workspace` in `workspace.rs`, capped at 64 entries and
      1 MiB. Clear it in `open` and `set_environment`, next to `cached_responses`.
- [ ] Add the overlay as a layer in `env::Variables::from_layers`, between file
      variables and the selected environment file, and update `known_names` and the
      existing tests for the precedence order.
- [ ] Expose the list of secret values from `Variables` for masking.

Tests, using the local test server in `test_support.rs`: a header set in `before`
reaches the server, an aborted request never reaches the server, assertions pass and
fail correctly, an `after` error leaves the response visible, a network error reaches
`ctx.error`, overlay precedence and clearing, an unknown id warning, and the caps.

Done when: the example above runs against a local server with the expected results.

## Milestone 4: app integration

Goal: users can trust, run, read and stop scripts in the GUI.

Trust, in `crates/posterman-core/src/state.rs` and `app.rs`:

- [ ] Add a `trusted_workspaces` set to `StateStore`, saved as a new optional field in
      `state.json`. Existing files load with the set empty, so no version bump is
      needed.
- [ ] In `start_request`, if the request has a plan and the workspace is not trusted,
      show a dialog with **Trust scripts**, **Send without scripts** and **Cancel**.
      Nothing is sent until a choice is made.
- [ ] Scripts never run on open, on save or on environment change; only on Send.

Running, in `app.rs`:

- [ ] Replace the call to `http::spawn` with `script::spawn` and change
      `InFlightRequest.receiver` to carry `ScriptOutcome`.
- [ ] In `poll_http_worker`, apply the overlay operations, attach the report to the
      response state and keep the named-response caching as it is.
- [ ] When a worker has run longer than the script and HTTP limits allow (about 40 s),
      show **Stop waiting**. It drops the receiver and lets the user send again; the
      old thread ends on its own and its result is discarded.
- [ ] Add a **Scripts** checkbox to the toolbar. When it is off, requests are sent
      without their plans.

Display, in `crates/posterman-egui/src/response.rs` and `cards.rs`:

- [ ] Add a `Scripts` tab next to Body and Headers (`ResponseTab` in core
      `response.rs`). It lists each hook with its duration, log lines, assertions with
      pass or fail, and errors. Clicking an error jumps to that line of the sidecar
      in Raw view.
- [ ] Add a small script badge to cards that have request-level hooks, and to every
      card when the file has file-level hooks.
- [ ] Add a **Vars (N)** popover next to **Cached (N)** that shows script-set
      variables with masked values and a clear button.
- [ ] Update the status line, for example "Response received · 2 assertions passed".

UI tests in `crates/posterman-egui/src/app/ui_tests.rs`, using the existing harness:

- [ ] The trust dialog appears on the first Send with a sidecar and not for a
      workspace without one.
- [ ] **Send without scripts** sends the request without running the sidecar.
- [ ] Trusting persists through `new_with_state_path`.
- [ ] **Stop waiting** allows a new send.

Done when: the full flow works by hand on WSLg with `examples/workspace`: trust,
run, read the report, set a variable, stop a stuck script.

## Milestone 5: docs, example, polish

- [ ] Add `examples/workspace/users.http.js` as a runnable example.
- [ ] Add a **Scripts** section to `README.md`: the file format, the hooks, the limits,
      the trust prompt, the list of what scripts cannot do, and the caveat that the
      timeout is best-effort.
- [ ] Update `SCRIPTING.md` to match the decisions at the top of this file.
- [ ] Update `FUTURE.md`: scripting is no longer a future item.
- [ ] Optional: JavaScript highlighting in Raw view (`SyntaxKind::Js`).
- [ ] Optional: a **New script file** action in the explorer menu for `.http` files.
- [ ] Final checks: `cargo fmt --check`, `cargo test --workspace`,
      `cargo clippy --workspace --all-targets -- -D warnings`, and a Windows smoke
      test of Send with a sidecar.

## Test matrix

These must pass before release. The first seven are covered in Milestones 1 and 3.

- An infinite loop stops within 50 ms of the deadline with an error that cannot be caught.
- `new Array(1e9).fill(1)` fails with out-of-memory and the process stays alive.
- Deep recursion hits the stack limit without crashing.
- A pathological regex is interrupted.
- No host globals other than the documented API are defined.
- Script-set variables are applied only after a successful hook.
- Secrets are masked in log output when a value is logged unchanged.
- The Windows cross-build succeeds.
- A slow-body loop is listed as a known limitation with a test that records it.

## Risks to watch

- **Deadline granularity.** Documented above. Track upstream reports on BigInt and
  interrupt handling (bellard/quickjs#546 and the QuickJS-NG audit issue) and upgrade
  rquickjs when fixes land.
- **rquickjs API churn.** Pin through `Cargo.lock` and upgrade on purpose.
- **C engine bugs.** A crash in QuickJS takes the process down. Keep process isolation
  on the later list.

## Later, not in this plan

`req.mock`, the `# @script` directive, `http.request` from scripts, helper includes,
`setup`/`teardown`, `onError` retry, response mutation, `vars.all()`,
`vars.persist` (only with a per-workspace opt-in), a killable child process for
scripts, and a second engine such as Lua.
