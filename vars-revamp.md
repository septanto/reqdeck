# Variable & Environment Model Redesign

## Goal Description

Simplify Posterman's variable and environment rules from five implicit layers into **three explicit, easy-to-predict scopes** ordered from static/workspace to dynamic/runtime, make OS process environment access explicit-only, and surface the active variable state in a unified **Variables Inspector** popover.

### New Mental Model

```mermaid
flowchart LR
    ENV["3. Environment\nenv/<name>.env\n(workspace, static)"]
    FILE["2. File\n@var = value\n(per .http file, static)"]
    SESS["1. Session\nvars.set()\n(in-memory runtime, literal)"]
    ENV -->|"overridden by"| FILE -->|"overridden by"| SESS
```

1. **Session (`vars.set()` in `.http.js`)** — Highest precedence. In-memory runtime overrides, cleared on workspace/environment switch or Session clear. Inserted **literally** (never re-expanded for `{{...}}`).
2. **File (`@var = value` in `.http`)** — Per-file static variables. Quotes kept literally; supports nested `{{...}}`, `{{$env.NAME}}`, and `# @name` response references.
3. **Environment (`env/<name>.env`)** — Selected workspace environment (single env file layer; `.env.local` is removed completely). Strips outer quotes and optional leading `export `; supports nested `{{...}}`, `{{$env.NAME}}`, and `# @name` response references.

Two orthogonal, **explicit-only** syntaxes (never collide with plain `{{name}}`):
- **`{{$env.NAME}}`** (and **`vars.env("NAME")`** in JS) — Explicitly reads OS process environment variable `NAME`. Inserted literally (never re-expanded). Never falls back implicitly for plain `{{NAME}}`.
- **`{{[file.http#]id.response.<selector>}}`** — Declarative `# @name` response references (unchanged; inserted literally).

---

## Key Breaking Changes & Security Rules

> [!IMPORTANT]
> **Breaking changes (pre-release):**
> - Workspace-root `.env.local` is no longer loaded automatically. Keep secrets in a gitignored `env/<name>.env` file or reference OS environment variables via `{{$env.NAME}}` (for example, `token={{$env.API_TOKEN}}` inside `env/dev.env`).
> - Plain `{{NAME}}` and `vars.get("NAME")` no longer fall back to OS process environment variables. Use `{{$env.NAME}}` in `.http`/`.env` files or `vars.env("NAME")` in `.http.js` scripts.
> - `vars.set("name", ...)` now **overrides** `@name = ...` in `.http` files (instead of being shadowed by it), and all "shadowed by file `@var`" warnings are removed.

> [!NOTE]
> **Secret masking across layers:**
> Because `.env.local` is removed and secrets may now live in `env/<name>.env` or OS env, secret-named variables (`*SECRET*`, `*TOKEN*`, `*KEY*`, `*PASS*`, `*AUTH*`, `*CREDENTIAL*`) are masked in hover tooltips, the Variables Inspector, and script logs across **Environment**, **Session (`Script`)**, and **Process (`$env.*`)** layers—as well as any variable that transitively expands a secret. File `@var` declarations whose own values are literal plaintext in the open `.http` file remain unmasked unless they transitively reference a masked variable.

---

## Execution Phases

The work is split into two phases so each phase compiles cleanly and passes the full CI suite:

- **Phase 1 — Core Variable Model, Explicit `$env`, & Scripting**: Sections 1–3 below, plus the minimal `posterman-egui` updates (`variable_tooltip.rs`, removing `shadowed_by_file_var` in `Session (N)`, trust modal copy, and updating existing tests).
- **Phase 2 — Unified Variables Inspector UI, Examples, & Docs**: Section 4's Variables Inspector popover (`toolbar_widgets.rs`, `toolbar.rs`, `editor_caches.rs`, `panels.rs`, inspector UI tests) and Section 5 (examples & documentation).

---

## Proposed Changes

### Phase 1 · 1. Core Variable & Environment Engine (`crates/posterman-core/src/env/`)

Store the three variable layers separately on `Variables` (plus `process_env` exclusively for explicit `$env.*` lookups) so provenance, override tracking, and `vars.unset()` fallback are clean and exact.

#### Modify `crates/posterman-core/src/env/mod.rs`
- Simplify `VarLayer` to three variants:
  ```rust
  #[derive(Clone, Debug, PartialEq, Eq)]
  pub enum VarLayer {
      /// Set by a script (`vars.set`) in the active session overlay. Highest precedence; inserted literally.
      Script,
      /// Declared with `@name = value` inside the active `.http` file.
      File,
      /// Loaded from a selected `env/<name>.env` file.
      Environment(PathBuf),
  }
  ```
- Update `is_masked_var`:
  ```rust
  pub fn is_masked_var(layer: &VarLayer, name: &str) -> bool {
      !matches!(layer, VarLayer::File) && is_secret_name(name)
  }
  ```
- Replace `base_entries` + `local_secrets` on `Variables` with dedicated layer maps:
  ```rust
  pub struct Variables {
      script_overlay: Values,
      file_entries: Values,
      env_entries: Values,
      env_path: Option<PathBuf>,
      process_env: Values,
  }
  ```
- Remove `.env.local` loading from `Variables::load`, `Variables::load_with_overlay`, and `Variables::load_with_overlay_lossy`.
- Add `overrides: Vec<VarLayer>` to `VarInspection` (listing lower-precedence layers that also define the same variable).
- Add `ProcessEnvInspection` (for hovering `{{$env.NAME}}`) and `VarEntrySummary` (for `Variables::inspect_all()` powering the Variables Inspector UI without ever cloning plaintext secrets into UI DTOs):
  ```rust
  #[derive(Clone, Debug, PartialEq, Eq)]
  pub struct ProcessEnvInspection {
      pub value: Option<String>,
      pub masked: bool,
  }

  #[derive(Clone, Debug, PartialEq, Eq)]
  pub struct VarEntrySummary {
      pub name: String,
      pub winning_layer: VarLayer,
      pub value: Option<String>,
      pub expanded: bool,
      pub masked: bool,
      pub overrides: Vec<VarLayer>,
  }
  ```
- Re-export `parse_process_env_ref` from `parse`.
- Update unit tests in `env/mod.rs` to cover:
  - Precedence `Session > File > Environment`
  - `.env.local` ignored
  - Plain `{{USER}}` / `{{PROC_VAR}}` rejected as undefined; `{{$env.PROC_VAR}}` resolves literally without re-expanding `{{...}}`
  - Nested `{{$env.NAME}}` inside `env/*.env` and `@var`
  - Secret-named `env/*.env`, `Script`, and `$env.*` masking (direct and transitive)
  - `inspect_all()` override lists and masking

#### Modify `crates/posterman-core/src/env/discover.rs`
- Remove `.env.local` reads and `extend_process_names` from `known_names_with_overlay`.
- `known_names_with_overlay` returns only names defined in `env/<name>.env`, `script_overlay`, and file `@var` declarations.
- Keep `process_values()` for populating `Variables::process_env` (used exclusively by `{{$env.NAME}}`, `vars.env()`, and secret log masking).

#### Modify `crates/posterman-core/src/env/parse.rs`
- Add `parse_process_env_ref(expr: &str) -> Result<Option<&str>>`:
  - Returns `Err` for incomplete `$env` / `$env.` or invalid name after `$env.`.
  - Returns `Ok(Some(name))` for `$env.<valid_name>`.
  - Returns `Ok(None)` for all other placeholder expressions.

#### Modify `crates/posterman-core/src/env/expand.rs`
- Flip `resolve_raw_layer` precedence to:
  1. `overlay.get(name)` → `VarLayer::Script`
  2. `self.file_entries.get(name)` → `VarLayer::File`
  3. `self.env_entries.get(name)` → `VarLayer::Environment(path)`
- Add `lower_layers_for(&self, name: &str, live_overlay: Option<&Values>) -> Vec<VarLayer>` to compute overridden lower layers.
- Update `expand()`:
  - Check `parse_process_env_ref(name)?` before `ResponseRef::parse(name)?`:
    - Look up in `self.process_env`; if missing, bail with `"Process environment variable '{env_name}' is not set"`.
    - Track `env_name` in `state.accessed_process`.
    - If `is_secret_name(env_name)`, set `*state.touched_secret = true`.
    - Insert literally (no recursive expansion).
- Add `Variables::get_process_env(&self, name: &str) -> Option<&str>`.
- Add `Variables::inspect_process_env(&self, name: &str) -> Option<ProcessEnvInspection>`.
- Add `Variables::inspect_all(&self) -> Vec<VarEntrySummary>` (iterates union of keys across `script_overlay`, `file_entries`, and `env_entries` in sorted order, calling `self.inspect(name)`).
- Update `secret_mask_values`: collect `>= 4`-char values from secret-named `env_entries`, secret-named `script_overlay` / `extra_script_vars`, secret-named `process_env`, and all `accessed_process_names` in `process_env`.

---

### Phase 1 · 2. Syntax Highlighting (`crates/posterman-core/src/highlight/`)

#### Modify `crates/posterman-core/src/highlight/http.rs`
- Update `placeholder_kind` to recognize `env::parse_process_env_ref(name)`:
  - `Ok(Some(env_name))` → `TokenKind::Variable` when `known.is_none()` or `std::env::var_os(env_name).and_then(|v| v.into_string().ok()).is_some()`, else `TokenKind::MissingVariable`.
  - `Err(_)` → `TokenKind::MissingVariable`.
- Automatically highlights `{{$env.NAME}}` in `.http` files, request cards, and `env/*.env` files without polluting `known_vars` or JS `vars.get()` completions.

#### Modify `crates/posterman-core/src/highlight/mod.rs`
- Add unit tests verifying valid present `{{$env.PATH}}` (or `CARGO_PKG_NAME`), missing `{{$env.POSTERMAN_UNSET_TEST_VAR}}`, and malformed `{{$env.}}` / `{{$env}}` highlight spans in both `http_spans` and `env_spans`.

---

### Phase 1 · 3. Workspace & Scripting (`crates/posterman-core/src/workspace/`, `request.rs`, `script/`)

#### Modify `crates/posterman-core/src/workspace/mod.rs`
- In `Workspace::save`, remove the `.env.local` special-case reload trigger (keep `self.session.selected_environment() == Some(buffer.path())`).
- Update comments and tests that previously used `.env.local`.

#### Modify `crates/posterman-core/src/request.rs`
- Remove `file_var_names` from `ScriptExecutionContext` construction (no longer needed for shadowing warnings).

#### Modify `crates/posterman-core/src/script/mod.rs`
- Remove `file_var_names` field from `ScriptExecutionContext`.

#### Modify `crates/posterman-core/src/script/prelude.js`
- Add `vars.env(name)` to `varsApi`:
  ```js
  env(name) {
    if (typeof name !== "string") {
      throw new TypeError("vars.env() expects a variable name string");
    }
    const raw = host.varEnv(name);
    const parsed = jsonParse(raw);
    return parsed === null ? undefined : parsed;
  },
  ```

#### Modify `crates/posterman-core/src/script/api/bindings.rs`
- Bind `host.varEnv(name)` calling `HostState::var_env(&name)`.

#### Modify `crates/posterman-core/src/script/api/host.rs`
- Remove `file_var_names`, `warned_shadowed`, and the `"Script variable '...' is shadowed by a file @... declaration"` warning from `commit_staged_ops`.
- Add `HostState::var_env(&mut self, name: &str) -> Result<Option<String>>`:
  - Validates `env::is_valid_name(name)`.
  - Looks up `self.variables.get_process_env(name)`.
  - When found, inserts `name` into `self.accessed_process_vars` and calls `self.refresh_secret_mask()` so the value is masked in logs.

#### Modify `crates/posterman-core/src/script/api/worker.rs` & `crates/posterman-core/src/script/api/mod.rs`
- Remove `file_var_names` from fallback `ScriptExecutionContext` in `worker.rs`.
- Update script integration tests in `script/api/mod.rs`:
  - Verify `vars.set("foo", "from-script")` overrides `@foo = from-file` without warning, and `vars.unset("foo")` falls back to `@foo = from-file`.
  - Verify `vars.get("PROC_VAR")` returns `undefined` while `vars.env("PROC_VAR")` returns the OS env value and masks it in logs.
  - Replace `.env.local` secret-masking tests with secret-named `env/dev.env` + `vars.env()` secret-masking tests.

#### Modify `crates/posterman-core/src/script/diagnostics.rs`
- Remove `vars.shadowed-by-file` diagnostic check and `paired_file_var_names` from `DiagnosticsContext`.
- Update unit tests accordingly.

#### Modify `crates/posterman-core/src/script/catalog.rs` & `crates/posterman-core/src/script/complete.rs`
- Add `vars.env` entry to API catalog (hover docs, completion, signature, snippet) and update `vars` / `vars.get` / `vars.require` / `vars.set` descriptions to reflect `Session > File @var > Environment` and explicit `vars.env()`.

---

### Phase 1 & 2 · 4. UI: Hover Tooltips (Phase 1) & Unified Variables Inspector (Phase 2) (`crates/posterman-egui/`)

#### Modify `crates/posterman-egui/src/variable_tooltip.rs`
- Update `layer_label` and `masked_caption` for the 3 `VarLayer` variants:
  - `VarLayer::Script` → `"Session variable · vars.set()"`
  - `VarLayer::File` → `"File variable · @var in this .http file"`
  - `VarLayer::Environment(path)` → `"Environment · env/<name>.env"`
- In `show_for_span`, handle `env::parse_process_env_ref(name)` with a dedicated `show_process_env` renderer (showing `Process environment · $env.<NAME>`, value preview or masked secret caption, or `"Undefined process environment variable"`).
- In `show_variable`, when `!info.overrides.is_empty()`, display a compact muted line (e.g. `"Overrides File @var, env/dev.env"`).
- Update undefined-variable helper text to: `"Checked session vars, file @vars, and the selected env/*.env. Use {{$env.NAME}} for OS env."`.

#### Modify `crates/posterman-egui/src/theme/toolbar_widgets.rs`
- Add `toolbar_variables_button(ui, count, open, enabled, compact, p) -> egui::Response`:
  - Matches the `26px` toolbar grid height and styling of `toolbar_env_button` / `toolbar_scripts_button`.
  - Uses `icons::VARIABLE`, shows count when `count > 0 && !compact`, and collapses to a `26×26` icon button in compact mode.
  - Accessible label: `"Variables"`.

#### Modify `crates/posterman-egui/src/toolbar.rs`
- Add `variables_popup_id() -> egui::Id`.
- Extend `ToolbarContext` with:
  - `variables_count: usize`
  - `variables_entries: &'a [posterman_core::env::VarEntrySummary]`
- Place `show_variables_popover` right next to `show_env_popover` (between `"Environment"` and `"Scripts"`).
- Update `show_env_popover` tooltip to `"Precedence: Session (vars.set) → File (@var) → Environment (env/*.env) · OS env: {{$env.NAME}}"`.
- Implement `show_variables_popover`:
  - Anchored dropdown (`width: 390.0`, `CloseOnClickOutside`, scrollable list `max_height: 320.0`).
  - Header with title `"Variables"`, active env pill (`dev` / `No env`), and compact precedence strip (`Session › File › Env · OS: {{$env.NAME}}`).
  - Search filter input (`Filter variables…`, stored in `ui.ctx().data` temp state per workspace) and layer filter chips (`All`, `Session`, `File`, `Env`).
  - One row per `VarEntrySummary`:
    - Variable name (monospace bold) + color-coded winning layer pill (`Session` = accent, `File` = text/subtle, `Env` = success).
    - Inline `×` remove button when `winning_layer == VarLayer::Script` (dispatches `ToolbarAction::RemoveScriptVar`).
    - Value line: truncated monospace preview, `⟨empty⟩`, or `•••••• masked` (when `entry.masked`, with no reveal button).
    - Subtle `"overrides File"` / `"overrides Env"` caption when `!entry.overrides.is_empty()`.
  - Empty state explaining how to add `env/*.env`, `@var`, or `vars.set()`.
  - Footer showing per-layer counts + `Clear session` (if any session vars) + `Close`.
- Remove `shadowed_by_file_var` from `ScriptVarRow` and `show_script_var_row` in `Session (N)`.

#### Modify `crates/posterman-egui/src/app/editor_caches.rs`
- Generalize `CachedVariables` / add `inspector_variables(&mut self, workspace: &Workspace) -> Option<Arc<env::Variables>>` so the Variables Inspector works on `.http`, `.http.js`, `.env`, or even when no file is open—with **zero** disk I/O while the popover is closed.
- Remove `file_var_names` from `PairedHttpMeta` and `DiagnosticsContext`.

#### Modify `crates/posterman-egui/src/app/panels.rs` & `crates/posterman-egui/src/app/modals.rs`
- In `show_toolbar`:
  - Compute `variables_count` cheaply from `self.caches.cached_known_variables(&self.workspace)` (already cached per frame, zero extra I/O).
  - Only when `egui::Popup::is_id_open(ctx, toolbar::variables_popup_id())`, call `self.caches.inspector_variables(&self.workspace)` and `vars.inspect_all()` to populate `ToolbarContext::variables_entries`.
  - Remove `shadowed_by_file_var` calculation for `ScriptVarRow`.
- In `app/modals.rs`: remove `.env.local` mention from the workspace script trust warning copy.

#### Modify `crates/posterman-egui/src/app/ui_tests/explorer.rs` & `crates/posterman-egui/src/app/ui_tests/cards.rs`
- Update toolbar layout assertions in `explorer.rs` to include `"Variables"` between `"Environment"` and `"Scripts"`.
- Update hover tooltip tests in `cards.rs` (secret-named `env/dev.env` var + transitive `@var` + `{{$env.NAME}}`, removing `.env.local`).
- Add headless UI tests for the Variables Inspector popover:
  - Opening the popover displays active `Session`, `File`, and `Env` variables with correct winning layers and `overrides` indicators.
  - Secret-named variables stay masked (`••••••`).
  - Layer filter chips and text search narrow the list.
  - Clicking remove on a Session variable unsets it and immediately reveals the underlying File/Env value.

---

### Phase 2 · 5. Examples & Documentation

- **Delete** `examples/workspace/.env.local.example`
- **New** `examples/workspace/env/dev.env` — ready-to-run `env/dev.env` matching `README.md` (`baseUrl=https://jsonplaceholder.typicode.com` plus commented `# token={{$env.API_TOKEN}}`).
- **Modify** `examples/workspace/.gitignore` — replace `.env.local` with a comment/example for gitignoring personal secret env files (e.g. `env/*.local.env`).
- **Modify** `README.md`, `docs/scripting.md`, `AGENTS.md`, `ROADMAP.md` — document the 3-layer precedence (`Session > File @var > Environment`), explicit `{{$env.NAME}}` / `vars.env()`, secret-name masking, removal of `.env.local`, and the Variables Inspector; also fix the pre-existing `README.md` note claiming `export ` is not supported in `.env` files.

---

## Verification Plan

### Automated Tests

Run the full CI suite (including standalone `posterman-core` without `scripting` feature and with `scripting` feature):

```sh
cargo fmt --check
cargo check -p posterman-core --locked
cargo test -p posterman-core --locked
cargo test -p posterman-core --features scripting --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

### Manual Verification

1. Launch with the sample workspace: `cargo run -- examples/workspace`
2. Select `dev` from the Environment dropdown and open `users.http`.
3. Click the **Variables** button next to the Environment dropdown:
   - Verify `baseUrl` (`Env`), `userId` (`File`), and `name` (`File`) appear with values and counts.
   - Add a secret-named variable (e.g. `api_token=supersecret`) to `env/dev.env`, save, and confirm it renders as `•••••• masked` in both the Variables Inspector and hover tooltips.
4. Run `get_user` (`Ctrl+Enter`) so `users.http.js` sets `last_user_id`:
   - Confirm `last_user_id` appears in the Variables Inspector under `Session`.
   - Test overriding `@userId` with `vars.set("userId", "99")` and verify the Session value wins and displays `overrides File`.
   - Click `×` on the Session variable in the inspector and confirm `@userId` immediately returns as the winning value.
5. Add `X-Path: {{$env.PATH}}` (or `{{$env.USER}}`) vs `X-Bad: {{USER}}` in `users.http`:
   - Confirm `{{USER}}` highlights red as undefined and blocks Send, while `{{$env.USER}}` highlights valid and shows `Process environment · $env.USER` on hover.
