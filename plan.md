# Scripting implementation plan

Step-by-step plan for adding pre-request and post-response scripts to Posterman, as
designed in `SCRIPTING.md`. Each milestone is one pull request that builds, passes
`cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`,
and can be merged on its own.

## Decisions this plan assumes

- **Timeout is best-effort.** QuickJS checks the deadline only every 10,000 loop jumps,
  so a loop body with one slow native call (about 18 ms for `JSON.parse` of 400 KB)
  delays the first check to roughly 5,000 iterations. Every Rust host callback checks the
  deadline/cancel flag on entry, `http::execute_resolved` checks `cancel` between body
  read chunks, and the UI offers an immediate **Cancel** button backed by an `AtomicBool`
  flag and drops the receiver so the user is never stuck waiting. A small `AtomicUsize`
  cap (4) on detached cancelled workers prevents unbounded zombie threads. A killable
  child process is the only hard stop and stays a later item.
- **Script-set variables** rank above `env/*.env`, `.env.local`, and process env, and
  below file `@var`s. They are inserted **literally** (never re-expanded for `{{...}}`)
  and cleared whenever the named-response cache is cleared.
- **Cut from the first version:** `vars.persist`, response mutation (`res.commit()`),
  `vars.all()`, `req.mock`, the `# @script` directive, shared helper includes, and any
  network call from a script.
- **`// @timeout` and `// @memory`** can only lower the defaults.
- **Hook names** are `before` and `after` at both file and request scope. Assertions
  support both fail-fast `expect(...)` (with `.not`) and named non-aborting
  `test(name, fn)` blocks.
- **Secret masking in logs** is best-effort: exact values (≥ 4 chars, longest-first) from
  `.env.local`, process env values that were accessed or have secret-like names, and
  secret-named script variables (`*SECRET*`, `*TOKEN*`, `*KEY*`, `*PASS*`, `*AUTH*`,
  `*CREDENTIAL*`) are replaced when a log line is written, without mangling unrelated
  shell variables.
- **Never parse or run JS on file open:** sidecar presence is shown with a 1-click
  `.http` ↔ `.http.js` pill in the editor header using a cheap file-existence check.
- **Engine-neutral core split:** pure-Rust script types (`ScriptPlan`, `ScriptLimits`,
  `HookReport`, `ScriptVars`, `OverlayOp`, `discover`, `ResponseTab::Scripts`,
  `trusted_workspaces`) are always compiled in `posterman-core`; only the `rquickjs`
  runtime backend (`js.rs`, `api.rs`, `script::spawn`) and script-only helper crates are
  gated behind `#[cfg(feature = "scripting")]`.

## Ground rules

Keep the guarantees in `README.md` intact throughout:

- `.http` and `.env` files are never rewritten to add scripts.
- No state is written inside the workspace. The trust decision goes to the existing
  user-local `state.json`.
- `posterman-core` stays UI-agnostic and builds and tests its pure-Rust script types,
  discovery, and overlay logic without a C toolchain (or crypto helper crates) when the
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
        test("returns access token", () => {
          expect(res.status).toBe(200);
          expect(res.json().access_token).toBeType("string");
        });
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
| 0 | The engine builds everywhere | `Cargo.toml` files, `scripts/build-windows.sh` |
| 1 | Bounded JavaScript runtime | `script/js.rs` |
| 2 | Sidecar discovery and limits | `script/discover.rs`, `workspace.rs`, `fs_safe.rs` |
| 3 | Hook pipeline, host API, literal overlay | `script/mod.rs`, `api.rs`, `prelude.js`, `env.rs`, `http.rs` |
| 4 | App integration, trust prompt, Cancel, Session popover | `app/`, `response/`, `toolbar.rs`, `state.rs` |
| 5 | Docs, example, polish | `README.md`, `ROADMAP.md`, `examples/`, `SCRIPTING.md` |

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
- [ ] Enable the `scripting` feature from `crates/posterman-egui/Cargo.toml` for both
      the normal and the dev dependency on `posterman-core`.
- [ ] Add `crates/posterman-core/src/script/mod.rs` (always compiled in `lib.rs` so
      engine-neutral types live here without `#[cfg]` sprawl), with a
      `#[cfg(feature = "scripting")]` smoke test that creates a runtime and evaluates
      `1 + 1`.
- [ ] Run `cargo build --workspace` and commit the updated `Cargo.lock`. Treat later
      rquickjs upgrades as deliberate changes, because its 0.x API breaks between
      minor versions.
- [ ] Confirm `cargo check -p posterman-core --locked` still builds without compiling
      rquickjs, so core needs no C toolchain when the feature is off.
- [ ] Run `nix build`. No flake change should be needed: nixpkgs' `buildRustPackage`
      uses the standard build environment, which includes a C compiler.
- [ ] Check `scripts/build-windows.sh` with the MinGW cross-build (set
      `CC_x86_64_pc_windows_gnu` / `AR_x86_64_pc_windows_gnu` if `cc` does not pick up
      the custom linker automatically).
- [ ] Push and confirm CI passes: Linux native and Windows MinGW cross-build (note:
      `windows-latest` MSVC is currently commented out in `.github/workflows/build.yml`;
      re-enable it if MSVC CI verification is wanted).

Done when: CI passes, `cargo check -p posterman-core --locked` skips `rquickjs`, and the
release binary grows by about 2 MB.

## Milestone 1: bounded runtime

Goal: a reusable runtime setup with limits, cancellation, and error reporting, with no
hooks yet.

New file `crates/posterman-core/src/script/js.rs`:

- [ ] `fn runtime(limits: Limits, cancel: Arc<AtomicBool>) -> Result<(Runtime, Context)>`
      creates the runtime, sets `set_memory_limit`, `set_max_stack_size`, and
      `set_interrupt_handler`. The interrupt closure returns `true` when the deadline
      has passed or `cancel.load(Ordering::Relaxed)` is true.
- [ ] Default limits: 64 MiB memory, 256 KiB script stack, 2 s per hook.
- [ ] Map JavaScript exceptions to a `ScriptError` with a kind (`Syntax`, `Runtime`,
      `Timeout`, `Cancelled`, `OutOfMemory`, `StackOverflow`), a message, and a
      `file:line` location. Pass the workspace-relative POSIX sidecar path through
      `EvalOptions.filename` so locations map back cleanly to workspace files.
- [ ] Document the deadline granularity in a comment on `Timeout`, and word the `Timeout`
      message to say the hook ran past its limit.
- [ ] Write unit tests directly in `js.rs` covering all bounds below.
- [ ] Add one slow test marked `#[ignore]` for the slow-body loop (`JSON.parse` on a
      400 KB document in a loop), so the limitation stays visible without slowing down
      `cargo test`.

Tests that must pass:

- `while (true) {}` stops within 50 ms of the deadline and `try/catch` cannot swallow it.
- Setting `cancel` from another thread interrupts `while (true) {}` before the deadline.
- `new Array(1e9).fill(1)` raises out-of-memory and the process survives.
- Deep recursion raises a stack-overflow error.
- `/(a+)+$/.test("a".repeat(40) + "b")` stops at the deadline.
- `typeof process`, `require`, `fetch`, `os`, and `std` are all `"undefined"`.

Done when: these tests pass and `ScriptError` carries a workspace-relative `file:line`.

## Milestone 2: sidecar discovery

Goal: find the sidecar for a request and read its limits, without running anything
(pure Rust, always compiled in `posterman-core`).

New file `crates/posterman-core/src/script/discover.rs` (plus helper in `fs_safe.rs`):

- [ ] `pub fn sidecar_path(http_path: &Path) -> PathBuf` maps `users.http` to
      `users.http.js` in the same folder, and `pub fn http_path_for_sidecar(path: &Path) -> Option<PathBuf>`
      maps `users.http.js` back to `users.http` (for the editor quick-switch pill).
- [ ] `pub fn has_sidecar(root: &Path, http_path: &Path) -> bool` performs a cheap
      `symlink_metadata` check inside the workspace without reading or running the file.
- [ ] `pub fn load(root: &Path, http_path: &Path) -> Result<Option<ScriptPlan>>` reads
      the sidecar when it exists. A missing sidecar is not an error. A sidecar that
      exists but fails a check is an error, so a bad script blocks the send before any
      network access.
- [ ] Checks: add a read-only no-symlink helper in `fs_safe.rs`
      (`resolve_regular_no_symlinks`) verifying the path is inside the workspace with no
      symlink components, not inside `.git`/`.posterman`, and is a regular file of at
      most 1 MiB and valid UTF-8.
- [ ] Parse `// @timeout <ms>` and `// @memory <MiB>` from leading comment lines. Take
      the value as the single token after the name and ignore anything else on the
      line. Clamp timeout to 50–2000 ms and memory to 8–64 MiB.
- [ ] `ScriptPlan { path, source, limits }` is attached to `PreparedRequest` in
      `workspace.rs` (when `load_scripts` is true). The plan carries source text only;
      the runtime is created later on the worker thread, because rquickjs' `Runtime` is
      `!Send` by default.
- [ ] `prepare_request_with` loads the plan after resolving variables when scripts are
      enabled, so turning off the **Scripts** toggle bypasses sidecar loading and
      validation completely.
- [ ] No change is needed for the explorer: the sidecar already shows up in the tree
      and opens in Raw view as plain text.

Tests: path mapping both ways, `has_sidecar`, missing sidecar, oversize file, non-UTF-8
file, symlinked sidecar, directive parsing with trailing comments, and clamping in both
directions.

Done when: a request with a sidecar gets a plan (when scripts are enabled) and one
without gets none, and `cargo test -p posterman-core` passes without `scripting`.

## Milestone 3: hook pipeline and host API

Goal: scripts run around the real request, entirely in `posterman-core`.

Dependencies in `crates/posterman-core/Cargo.toml`:

- [ ] Add `sha2`, `hmac`, `base64`, `percent-encoding`, and `uuid` (`features = ["v4"]`)
      as **optional** dependencies gated behind `scripting` (matching the existing major
      versions in `Cargo.lock` for `base64`, `percent-encoding`, and `uuid` to avoid
      duplicate crates), so `posterman-core` without `scripting` stays dependency-light.

Pipeline, in `crates/posterman-core/src/script/mod.rs` and `http.rs`:

- [ ] Keep `http::spawn` and `http::spawn_resolved` intact, and add
      `pub(crate) fn execute_resolved(request: &Request, timeout: Duration, cancel: &AtomicBool) -> Result<HttpResponse>`
      in `http.rs` (`reject_placeholders = false`, matching `spawn_resolved` so literal
      `{{` from cached responses, literal script vars, and `req.setBody` are preserved).
      Check `cancel` between response body read chunks so cancelling a slow download
      aborts promptly.
- [ ] `pub fn spawn(prepared: PreparedRequest, cancel: Arc<AtomicBool>, on_done) -> Result<Receiver<ScriptOutcome>>`
      starts a worker thread (`posterman-script`, explicit 8 MiB stack because Windows
      gives threads 1 MiB by default). Track detached/cancelled script workers with an
      `AtomicUsize` (cap at 4) and refuse new scripted sends with a clear error while
      the cap is hit. When `prepared.script` is `None`, call `http::execute_resolved`
      directly without creating a QuickJS runtime.
- [ ] Inside one `Context::with` when a sidecar plan is present: create the runtime,
      evaluate the sidecar, let `posterman.script({...})` register the hooks, run file
      `before`, then request `before`, check `cancel`, send HTTP, check `cancel`, run
      request `after`, then file `after`.
- [ ] Warn if the sidecar evaluates cleanly without calling `posterman.script(...)`.
      Error if `posterman.script(...)` is called more than once.
- [ ] Report a warning when `requests` contains an id that no `# @name` in the file
      matches, to catch typos.
- [ ] A `before` error, `req.abort(msg)`, or `cancel` stops the send and produces no
      network call.
- [ ] When the HTTP call fails, `res` is `null` and `ctx.error` holds the message.
      An `after` error is recorded in `HookReport` and never hides the response.
- [ ] Reject `async` hook functions with a clear error. Promise jobs are not run.
- [ ] Reset the deadline before each hook.
- [ ] Stage `vars.set` / `vars.unset` per hook: a hook sees its own writes via
      `vars.get`, and its ops commit to the worker's working map and outgoing
      `Vec<OverlayOp>` only if that hook finishes without throwing.
- [ ] `ScriptOutcome { response: Result<HttpResponse>, report: HookReport, overlay: Vec<OverlayOp>, effective_method: String, effective_url: String }`
      is sent over the channel.

Host API, in `crates/posterman-core/src/script/api.rs` and `prelude.js`:

- [ ] `req`: `method`, `url`, `headers` (frozen lowercase snapshot), `body`, `json()`,
      `header(name)`, `allHeaders(name)`, `setHeader`, `addHeader`, `removeHeader`,
      `query(name)`, `setQuery(name, value)`, `removeQuery(name)` (backed by
      `reqwest::Url`), `setBody`, `setJson` (auto-sets `Content-Type: application/json`
      if no `Content-Type` header is already set), `abort(msg)`. Make `method`, `url`,
      and `body` consistently assignable alongside explicit setters, and reject writes
      to unknown properties loudly.
- [ ] `res` (read-only): `status`, `reason`, `url`, `elapsedMs`, `headers` (frozen
      lowercase snapshot), `header(name)`, `text()`, `json()`, `truncated`. Body access
      is lazy through a host function and capped at 8 MiB.
- [ ] `vars`: `get`, `require`, `set`, `unset`.
- [ ] `test(name, fn)` and `expect` (with `.not`): `toBe`, `toEqual`, `toContain`,
      `toMatch`, `toBeTruthy`, `toHaveKey`, `toHaveLength`, `toBeOneOf`, `toBeType`,
      `toBeGreaterThan`, `toBeLessThan`. Bare `expect(...)` fails fast; `test(name, fn)`
      catches assertion/runtime errors per block and records a named pass/fail entry so
      later `test(...)` blocks still run.
- [ ] Helpers: `log`, `console.log/warn/error`, `fail`, `crypto.uuid`,
      `crypto.sha256`, `crypto.hmacSha256`, `base64.encode/decode`,
      `url.encode/decode`, `now`.
- [ ] `ctx`: `run` (per-send scratch object), `file`, `requestId`, `requestName`,
      `env`, `error`.
- [ ] Cross the boundary as JSON only: build inputs with `json_parse` and read results
      back with `json_stringify`. Every host function checks deadline/cancellation on
      entry and validates its arguments, including variable names through
      `env::is_valid_name`.
- [ ] Cap logs at 256 entries and 64 KiB. Mask secret values on the Rust side
      (longest-first, ≥ 4 chars) when a line is written: all `.env.local` values,
      process env values that were accessed via resolution/`vars.get` or whose key name
      matches secret patterns (`*SECRET*`, `*TOKEN*`, `*KEY*`, `*PASS*`, `*AUTH*`,
      `*CREDENTIAL*`), and `ScriptVars` entries whose key name matches those same
      secret patterns.

Script-set variables (always compiled in `posterman-core`):

- [ ] Add a `ScriptVars` overlay map to `Workspace` in `workspace.rs`, capped at 64
      entries and 1 MiB. Add a `clear_session_state(&mut self)` helper that clears both
      `cached_responses` and `script_vars` (and reloads `env_names`), and call it in all
      6 places `cached_responses` is currently cleared (`open`, `set_environment`, and
      selected-env invalidation in `rename_file`, `delete_file`, `rename_dir`,
      `delete_dir`).
- [ ] Add the overlay as a **literal** (non-expanded) layer in `env::Variables`, between
      file `@var`s and the selected environment file, so stored API response values
      containing `{{...}}` are never re-expanded. Update `known_names`,
      `Workspace::reload_env_names`, and precedence tests.
- [ ] Expose `Variables::get_expanded_with_responses(name, current_file, responses)` so
      `vars.get("token")` resolves file `@var` bindings that reference cached `# @name`
      responses, plus the secret masking list (`.env.local` + referenced/secret-named
      process env + secret-named `ScriptVars`).
- [ ] Warn in `HookReport` when a hook sets a variable name that is shadowed by a file
      `@var` in the active `.http` file.

Tests, using `test_support.rs`: header/query/body/method mutations in `before` reach the
server (including literal `{{` bodies and `setJson` default `Content-Type`), `req.abort`
produces no network call, bare `expect` (including `.not` and numeric/length matchers)
and named `test()` blocks report passes/failures properly, `after` error leaves the
response visible, network error reaches `ctx.error`, `cancel` interrupts host-callback
loops / slow body reads / skips `after` hooks, detached-worker cap refuses excess zombie
workers, `vars.get` expands `@var` referencing a cached `# @name` response, overlay
precedence + literal non-expansion + clearing + shadowing warning, unknown id / missing
`posterman.script` warnings, secret masking (including secret-named `ScriptVars`)
without mangling benign shell values, and log/overlay caps.

Done when: the target example runs against a local server with the expected results.

## Milestone 4: app integration

Goal: users can trust, run, inspect, navigate, and cancel scripts in the GUI.

Trust, in `crates/posterman-core/src/state.rs`, `toolbar.rs`, and `app/`:

- [ ] Add a `trusted_workspaces` set to `StateStore`, saved as a new optional field in
      `state.json`. Existing files load with the set empty, so no version bump is needed.
      Add `is_workspace_trusted`, `trust_workspace`, and `revoke_workspace_trust`.
- [ ] In `start_request`, prepare the request first (passing `load_scripts: self.scripts_enabled`),
      and check trust **before** calling `self.response.begin(...)` so clicking
      **Cancel** preserves the previous response.
- [ ] If the request has a plan and the workspace is not trusted, show a modal dialog
      naming the workspace path and sidecar file (`api/users.http.js`), with a **View
      script** action (opens the sidecar without trusting) plus **Trust scripts**, **Send
      without scripts**, and **Cancel**. Include the dialog in `ActiveModal` so
      shortcuts and toolbar actions are blocked while it is open.
- [ ] Add **Revoke script trust** to the main menu in `toolbar.rs` when the current
      workspace is trusted.
- [ ] Scripts never run on open, on save, or on environment change; only on Send.

Running & cancelling, in `app/`:

- [ ] Switch `start_request` to `script::spawn`, storing `receiver` and
      `cancel: Arc<AtomicBool>` on `InFlightRequest`.
- [ ] In `poll_http_worker`, verify `workspace_root` and `selected_environment` still
      match the in-flight snapshot before applying `ScriptOutcome.overlay` (and refresh
      `env_names`), update `response.origin` with the effective method if mutated, attach
      `HookReport`, and keep named-response caching as it is.
- [ ] Show an immediate **Cancel** button in the pending response pane (and status bar)
      while a request is in flight. Clicking it sets `cancel.store(true, Ordering::Relaxed)`,
      drops the receiver, resets `sending_block`, and lets the user send again right away
      while the old worker exits cleanly.
- [ ] Add a compact **Scripts** toggle (toolbar icon toggle or main menu item, reflected
      on the `.http.js` editor pill). When it is off, `prepare_request` skips loading
      sidecars completely.
- [ ] Support **Re-run `<request>`** (`Ctrl+Enter` and editor-header button) while
      editing a `.http.js` sidecar: remember the paired `.http` file's last-active/last-sent
      request, autosave `.http.js` first, and prepare/send that paired `.http` request
      in place without bouncing back to the `.http` file.

Display, caching & navigation, in `crates/posterman-egui/src/response/`, `app/`, and
`toolbar.rs`:

- [ ] Add `ResponseTab::Scripts` next to `Body` and `Headers` (`crates/posterman-core/src/response.rs`),
      and implement `copy_text()` for it (working even when `self.response` is `None`).
- [ ] Update `PanelResponseCache` and `stash_displayed_response` so states with
      `response.is_none()` and `script_report.is_some()` (`before` errors / aborts) are
      preserved (counting report bytes in `state_bytes`). In `sync_response_panel`,
      when editing a `.http.js` sidecar, keep displaying the paired `.http` file's last
      response/script report instead of blanking the panel.
- [ ] Refactor `ResponseView::show` so the tab bar and **Scripts** tab remain accessible
      even when `self.state.response` is `None` (`before` error, `req.abort`, or HTTP
      error with `after` hook output). Auto-select `ResponseTab::Scripts` on `before`
      failures / aborts (and when loading a cached state that has only a `HookReport`).
      When `after` fails or a test fails with a valid response, keep `self.state.error`
      as `None` (so the response stays visible) and show a failure badge on **Scripts**.
- [ ] Render the **Scripts** tab: each hook with duration, log lines, named `test()`
      results and assertions with pass/fail badges, warnings, and errors. Clicking an
      error with `file:line` opens the sidecar in Raw view and jumps to that line via
      the existing `pending_raw_jump` mechanism (autosaving the active buffer first)
      while keeping the **Scripts** tab visible.
- [ ] Add a 1-click `.http` ↔ `.http.js` switch pill in the editor header bar:
      - On a `.http` file whose sidecar exists (`discover::has_sidecar`), show a clickable
        script pill (`users.http.js`, showing untrusted / disabled state visually) that
        opens the sidecar.
      - On a `.http.js` file whose paired `.http` file exists, show a clickable
        `← users.http` pill to jump back alongside the **Re-run `<request>`** button.
- [ ] Merge **Cached (N)** and script variables into a single **Session (N)** toolbar
      popover (two sections: **Script variables** and **Cached responses**, plus one
      **Clear all** button) so the toolbar stays uncluttered at narrow widths. Mask
      secret-named script variables by default, offer click-to-reveal for non-secret
      values, show a shadowing note if overridden by a file `@var` in the open file,
      and keep per-entry remove actions.
- [ ] Show a one-line notice in Rename / Delete file dialogs when the target `.http` file
      has a paired `.http.js` sidecar so scripts are not silently detached.
- [ ] Update the status line, for example `"Response received · 2 checks passed"` or
      `"Response received · 1 check failed"`.

UI tests in `crates/posterman-egui/src/app/ui_tests.rs`, using the existing harness:

- [ ] The trust dialog appears on the first Send with a sidecar (showing the sidecar
      name and **View script**) and not for a workspace without one; **Cancel**
      preserves any existing response.
- [ ] **Send without scripts** sends the request without running the sidecar; disabling
      the **Scripts** toggle bypasses even an invalid sidecar.
- [ ] Trusting and revoking trust persist through `new_with_state_path`.
- [ ] **Cancel** sets the cancel flag, clears the in-flight worker, and allows a new send.
- [ ] Switching workspace or environment while a request is in flight prevents its
      overlay writes from leaking into the new context.
- [ ] Clicking a script error in the **Scripts** tab opens the sidecar at that line
      while keeping the **Scripts** report visible, and `Ctrl+Enter` from `.http.js`
      autosaves and re-runs the paired `.http` request.

Done when: the full flow works by hand on WSLg with `examples/workspace`: trust, run,
switch between `.http` and `.http.js`, edit and re-run directly from `.http.js`, read
the report, inspect **Session (N)**, cancel a slow script, and revoke trust.

## Milestone 5: docs, example, polish

- [ ] Add `# @name` directives to `examples/workspace/users.http` and add a matching
      `examples/workspace/users.http.js` as a runnable example.
- [ ] Add a **Scripts** section to `README.md`: the file format, hooks, `test()`/`expect()`,
      limits, trust prompt + revocation, secret masking rules, what scripts cannot do,
      and the best-effort timeout caveat.
- [ ] Update `ROADMAP.md`: mark scripting as implemented and keep only deferred items
      (process isolation, helper includes, `req.mock`, etc.) as planned.
- [ ] Optional: JavaScript highlighting in Raw view (`SyntaxKind::Js`).
- [ ] Optional: a **New script file** action in the explorer menu / `+ Script` button in
      the `.http` editor header when no sidecar exists yet (pre-populated with `# @name`
      ids from the `.http` file).
- [ ] Final checks: `cargo fmt --check`, `cargo test --workspace`,
      `cargo clippy --workspace --all-targets -- -D warnings`,
      `cargo check -p posterman-core --locked`, `cargo test -p posterman-core --locked`,
      and a Windows smoke test of Send with a sidecar.

## Test matrix

These must pass before release.

- An infinite loop stops within 50 ms of the deadline with an error that cannot be caught.
- Setting the cancel flag interrupts a running hook, a host-callback loop, or a slow
  HTTP body read, and detached workers are capped.
- `new Array(1e9).fill(1)` fails with out-of-memory and the process stays alive.
- Deep recursion hits the stack limit without crashing.
- A pathological regex is interrupted.
- No host globals other than the documented API are defined.
- Script-set variables are applied only after a successful hook, never re-expanded for
  `{{...}}`, and discarded if workspace or environment changed mid-flight.
- `.env.local` secrets, referenced/secret-named process env vars, and secret-named
  script variables are masked in log output without mangling ordinary shell variables.
- The Windows MinGW cross-build succeeds.
- A slow-body loop is listed as a known limitation with an `#[ignore]` test that records it.

## Risks to watch

- **Deadline granularity.** Documented above. Track upstream reports on BigInt and
  interrupt handling (bellard/quickjs#546 and the QuickJS-NG audit issue) and upgrade
  rquickjs when fixes land.
- **rquickjs API churn.** Pin through `Cargo.lock` and upgrade on purpose.
- **C engine bugs.** A crash in QuickJS takes the process down. Keep process isolation
  on the later list; the JSON-only host boundary already provides the seam for it.

## Later, not in this plan

`req.mock`, the `# @script` directive, `http.request` from scripts, workspace-level
hooks or helper includes, `setup`/`teardown`, `onError` retry, response mutation,
`vars.all()`, `vars.persist` (only with a per-workspace opt-in), a killable child process
for scripts, and a second engine such as Lua.
