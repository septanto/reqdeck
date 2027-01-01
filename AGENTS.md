# AGENTS.md

Instructions for coding agents working in ReqDeck (Rust 2024, MSRV `1.100.1`).

## Workspace Layout

- `crates/reqdeck-core`: UI-agnostic domain logic (`.http` parser/formatter/editor, layered env & variable resolution, `# @name` response cache, blocking `reqwest`+`rustls` HTTP client, OpenAPI 3.0/3.1 import, safe workspace file ops, response formatters/highlighters, user-local `StateStore`, QuickJS scripting, shared `runner::Runner`).
- `crates/reqdeck-egui`: `eframe`/`egui` (`wgpu`) desktop app producing the `reqdeck` binary (`src/main.rs`).
- `crates/reqdeck-cli`: headless CLI binary (`reqdeck-cli`) with `list`, `envs`, and `run` subcommands backed by `reqdeck_core::runner::Runner`.

Keep domain logic in `reqdeck-core` with zero `egui`/`eframe` dependencies.

## Cargo & Feature Gotchas

- Root `Cargo.toml` sets `default-members = ["crates/reqdeck-egui"]`. Bare `cargo test` or `cargo clippy` skips `reqdeck-core`—use `--workspace` or `-p reqdeck-core`.
- `reqdeck-core` gates QuickJS-NG (`rquickjs`) behind the non-default `scripting` feature, which `reqdeck-egui` enables. Workspace-wide commands feature-unify `scripting` on, hiding broken `#[cfg(feature = "scripting")]` gates; always check `reqdeck-core` standalone without it.
- Running QuickJS unit tests inside `reqdeck-core` directly requires `--features scripting`; otherwise `script::js` and `script::api` are skipped.
- `egui_kittest` is pinned (`=0.38.0`) to match `eframe = "0.38.0"`.

## Developer Commands

CI (`.github/workflows/build.yml`, Ubuntu + Windows MSVC) runs this exact sequence:

```sh
cargo fmt --check
cargo check -p reqdeck-core --locked
cargo test -p reqdeck-core --locked runner::
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --locked --release
cargo build -p reqdeck-cli --locked --release
```

Focused commands:

```sh
# Single test in core (add --features scripting for QuickJS tests)
cargo test -p reqdeck-core <filter>
cargo test -p reqdeck-core --features scripting script::api

# Headless UI tests (submodules: cards, code_editor, explorer, modals, pins, response, scripts)
cargo test -p reqdeck-egui app::ui_tests::cards

# Kani formal verification harnesses in reqdeck-core (requires cargo-kani)
cargo kani -p reqdeck-core

# Run GUI with sample workspace (unset WAYLAND_DISPLAY to force X11)
cargo run -- examples/workspace
```

Nix users can enter the dev shell with `nix develop` (or `direnv allow` via `.envrc`), which configures the Rust toolchain and Linux runtime `LD_LIBRARY_PATH` (Wayland/X11/Vulkan/dbus + `zenity`).

## Core Invariants

- **Pre-release (no backward compatibility)**: ReqDeck is not yet released. Do not add migration layers or backward-compatibility shims for internal formats (`state.json`, configs, session state, etc.); when a stored format becomes incompatible, delete/ignore it and fall back to fresh state.
- **Plain-text source of truth**: Never persist expanded variables, secrets, or hidden `.reqdeck` metadata inside a workspace. User-local UI state (last workspace, prefs, pins, script trust) is stored outside workspaces in `state.json` via `reqdeck_core::state::StateStore`.
- **Lossless, atomic file I/O**: Preserve UTF-8 BOMs, LF/CRLF/mixed line endings, final-newline presence, and Unix permissions (`EditorBuffer` / `file_ops`). Refuse to overwrite externally modified files. Route all workspace path validation and file mutations through `fs_safe` (no symlinks, no traversal, no `.git`/`.reqdeck`, portable Windows-safe names, 8 MiB text cap, atomic `RENAME_NOREPLACE` on Linux).
- **Variable precedence & secret safety**: `Session` (`script overlay`, literal, never re-expanded for `{{...}}`) → `File @var` → `Environment` (`env/*.env`). OS process env is explicit-only (`{{$env.NAME}}` / `vars.env("NAME")`, literal, never re-expanded). Keep named-response caches and script vars in-memory only, cleared on workspace/environment switch, and never leak secret-named values (`env/*.env`, script, or `$env.*`) in errors, hover tooltips, the Variables Inspector, or script logs.
- **Scripting runtime**: The JS prelude is `crates/reqdeck-core/src/script/prelude.js` (embedded via `include_str!` in `script/api/bindings.rs`). Hooks are synchronous-only and run on a dedicated `"reqdeck-script"` thread (8 MiB stack) with a fresh QuickJS runtime per send.
- **Icons**: Lucide v1.86.0 is embedded from `crates/reqdeck-egui/assets/lucide.ttf` (`crates/reqdeck-egui/src/icons.rs`).

## Testing Notes

- All tests live in inline `#[cfg(test)]` modules (no `tests/` dirs) and run headlessly with loopback servers (`reqdeck_core::test_support::TestServer`, gated on `test-support` feature) and no external network or display server.
- Property-based tests (`proptest`) live in inline `#[cfg(test)]` modules in both `reqdeck-core` (variables/secret masking, `fs_safe`, `EditorBuffer`, `LineIndex`, `Selection`, `EditHistory`, `ScriptVars`, `.http` parser/body boundaries, `fold_form_urlencoded_body`) and `reqdeck-egui` (`PanelResponseCache`, `RequestSession`, `FileCardState`, `EditorCaches`, virtualized list ranges) and run as part of `cargo test --workspace`.
- Kani bounded model-checking harnesses live in inline `#[cfg(kani)] mod kani_proofs` modules inside `reqdeck-core` and run in CI via `.github/workflows/kani.yml` (`cargo kani -p reqdeck-core`). Keep `[workspace.lints.rust] unexpected_cfgs` configured with `cfg(kani)` and avoid calling `#[cfg(test)]`-only helpers from `#[cfg(kani)]` modules.
- Add `proptest` / Kani when introducing or changing **pure, invariant-rich core logic** where edge cases matter: prefer **Kani** for small, bounded, zero-I/O slicing/indexing/safety functions (e.g., UTF-8 boundary handling, idempotence, bounds), and **`proptest`** for round-trip, state-machine, or normalization invariants over arbitrary inputs. For heuristic diagnostics, UI layouts, or I/O glue, prefer targeted unit/UI tests instead.
- Full-UI tests in `crates/reqdeck-egui/src/app/ui_tests/` use `egui_kittest::Harness` with `icons::install(&cc.egui_ctx)`.
- `ReqDeckApp::new` sets `storage_path = None` under `#[cfg(test)]` so tests do not touch real `state.json`; use `ReqDeckApp::new_with_state_path` when testing persistence.

## References

- `README.md`: user-facing behavior, file formats, and controls
- `docs/cli.md`: `reqdeck-cli` subcommands, JSON schema, exit codes, and agent usage
- `docs/scripting.md`: scripting API, directives, and limits
- `ROADMAP.md`: completed vs planned features
