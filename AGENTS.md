# AGENTS.md

Instructions for coding agents working in Posterman (Rust 2024, MSRV `1.100.1`).

## Workspace Layout

- `crates/posterman-core`: UI-agnostic domain logic (`.http` parser/formatter/editor, layered env & variable resolution, `# @name` response cache, blocking `reqwest`+`rustls` HTTP client, OpenAPI 3.0/3.1 import, safe workspace file ops, response formatters/highlighters, user-local `StateStore`, QuickJS scripting).
- `crates/posterman-egui`: `eframe`/`egui` (`wgpu`) desktop app producing the `posterman` binary (`src/main.rs`).

Keep domain logic in `posterman-core` with zero `egui`/`eframe` dependencies.

## Cargo & Feature Gotchas

- Root `Cargo.toml` sets `default-members = ["crates/posterman-egui"]`. Bare `cargo test` or `cargo clippy` skips `posterman-core`—use `--workspace` or `-p posterman-core`.
- `posterman-core` gates QuickJS-NG (`rquickjs`) behind the non-default `scripting` feature, which `posterman-egui` enables. Workspace-wide commands feature-unify `scripting` on, hiding broken `#[cfg(feature = "scripting")]` gates; always check `posterman-core` standalone without it.
- Running QuickJS unit tests inside `posterman-core` directly requires `--features scripting`; otherwise `script::js` and `script::api` are skipped.
- `egui_kittest` is pinned (`=0.38.0`) to match `eframe = "0.38.0"`.

## Developer Commands

CI (`.github/workflows/build.yml`, Ubuntu + Windows MSVC) runs this exact sequence:

```sh
cargo fmt --check
cargo check -p posterman-core --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --locked --release
```

Focused commands:

```sh
# Single test in core (add --features scripting for QuickJS tests)
cargo test -p posterman-core <filter>
cargo test -p posterman-core --features scripting script::api

# Headless UI tests (submodules: cards, explorer, modals, pins, response, scripts)
cargo test -p posterman-egui app::ui_tests::cards

# Run GUI with sample workspace (unset WAYLAND_DISPLAY to force X11)
cargo run -- examples/workspace

# Cross-build Windows x64 from Linux/WSL (needs mingw-w64 gcc + dlltool and x86_64-pc-windows-gnu target)
bash scripts/build-windows.sh
```

Nix users can enter the dev shell with `nix develop` (or `direnv allow` via `.envrc`), which configures the Rust toolchain and Linux runtime `LD_LIBRARY_PATH` (Wayland/X11/Vulkan/dbus + `zenity`).

## Core Invariants

- **Pre-release (no backward compatibility)**: Posterman is not yet released. Do not add migration layers or backward-compatibility shims for internal formats (`state.json`, configs, session state, etc.); when a stored format becomes incompatible, delete/ignore it and fall back to fresh state.
- **Plain-text source of truth**: Never persist expanded variables, secrets, or hidden `.posterman` metadata inside a workspace. User-local UI state (last workspace, prefs, pins, script trust) is stored outside workspaces in `state.json` via `posterman_core::state::StateStore`.
- **Lossless, atomic file I/O**: Preserve UTF-8 BOMs, LF/CRLF/mixed line endings, final-newline presence, and Unix permissions (`EditorBuffer` / `file_ops`). Refuse to overwrite externally modified files. Route all workspace path validation and file mutations through `fs_safe` (no symlinks, no traversal, no `.git`/`.posterman`, portable Windows-safe names, 8 MiB text cap, atomic `RENAME_NOREPLACE` on Linux).
- **Variable precedence & secret safety**: `Session` (`script overlay`, literal, never re-expanded for `{{...}}`) → `File @var` → `Environment` (`env/*.env`). OS process env is explicit-only (`{{$env.NAME}}` / `vars.env("NAME")`, literal, never re-expanded). Keep named-response caches and script vars in-memory only, cleared on workspace/environment switch, and never leak secret-named values (`env/*.env`, script, or `$env.*`) in errors, hover tooltips, the Variables Inspector, or script logs.
- **Scripting runtime**: The JS prelude is `crates/posterman-core/src/script/prelude.js` (embedded via `include_str!` in `script/api/bindings.rs`). Hooks are synchronous-only and run on a dedicated `"posterman-script"` thread (8 MiB stack) with a fresh QuickJS runtime per send.
- **Icons**: Lucide v1.86.0 is embedded from `crates/posterman-egui/assets/lucide.ttf` (`crates/posterman-egui/src/icons.rs`).

## Testing Notes

- All tests live in inline `#[cfg(test)]` modules (no `tests/` dirs) and run headlessly with loopback servers (`posterman_core::test_support::TestServer`, gated on `test-support` feature) and no external network or display server.
- Full-UI tests in `crates/posterman-egui/src/app/ui_tests/` use `egui_kittest::Harness` with `icons::install(&cc.egui_ctx)`.
- `PostermanApp::new` sets `storage_path = None` under `#[cfg(test)]` so tests do not touch real `state.json`; use `PostermanApp::new_with_state_path` when testing persistence.

## References

- `README.md`: user-facing behavior, file formats, and controls
- `docs/scripting.md`: scripting API, directives, and limits
- `ROADMAP.md`: completed vs planned features
