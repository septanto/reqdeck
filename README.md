# ReqDeck

A local-only, file-based REST API client built with Rust and [egui](https://github.com/emilk/egui).

ReqDeck operates directly on plain-text `.http` and `.env` files in your repository—compatible with VS Code REST Client and IntelliJ HTTP Client—with no accounts, no telemetry, and no hidden `.reqdeck` workspace metadata.

> **Status:** ReqDeck is currently pre-release. See [`ROADMAP.md`](ROADMAP.md) for what is implemented and what is planned.

## Overview

- **Plain-text source of truth**: `.http` request files and `env/*.env` files live cleanly in Git. Saves are atomic and preserve line endings, UTF-8 BOMs, and file permissions without overwriting externally modified files.
- **Cards & Raw views**: switch between collapsible per-request cards (with inline editing, pinning, and one-click send) and a syntax-highlighted, line-numbered raw text editor. Step through a file's requests in either view with `Alt+↑` / `Alt+↓`.
- **Layered variables & request chaining**: combine in-memory session variables, file-scoped `@var = value` declarations, `env/*.env` files, explicit OS environment variables (`{{$env.NAME}}`), and `# @name` response references (`{{req.response.body.path}}`), with hover inspection and automatic secret masking.
- **Rich response inspection**: foldable and filterable JSON/YAML trees, pretty-printed XML/HTML, virtualized CSV/TSV tables, Server-Sent Events (SSE), inline image previews (PNG, JPEG, WebP, SVG), and raw/hex views.
- **Sandboxed JavaScript hooks**: optional `<file>.http.js` sidecars powered by QuickJS-NG for pre-request/post-response hooks and `test()` / `expect()` assertions, editable per request in the **Before send** and **After response** tabs of each card (see [`docs/scripting.md`](docs/scripting.md)).
- **Headless CLI runner (`reqdeck-cli`)**: run single requests, chained sequences (`--name login --name profile`), or entire `.http` files from a terminal, CI pipeline, or AI agent with text or `--json` output, `--max-body` truncation, secret masking, and CI exit codes (see [`docs/cli.md`](docs/cli.md)).
- **Workspace tools**: fuzzy quick finder (`Ctrl+P`) across files and requests, `.gitignore`-aware explorer with safe file actions, multipart/binary request bodies (`< ./file.bin`, `<@ ./template.json`), cURL import & export (template and resolved POSIX shell commands), OpenAPI 3.0 / 3.1 import, and Postman Collection v2.1 import (with optional Postman Environment and commented `.http.js` script stubs).

## Build & Run

Requires **Rust 1.100.1** or newer. Supported desktop targets are **Linux** and **Windows (x64)**.

### Linux

Install system build and GUI libraries:

- **Ubuntu / Debian**:
  ```sh
  sudo apt install build-essential pkg-config libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libx11-dev libvulkan1 mesa-vulkan-drivers libgl1-mesa-dri
  ```
- **Arch Linux**:
  ```sh
  sudo pacman -S base-devel libxkbcommon libxkbcommon-x11 wayland libx11 vulkan-icd-loader mesa
  ```

Build and run with the included sample workspace:

```sh
cargo run -- examples/workspace
```

Select the `dev` environment, open `users.http`, and press `Ctrl+Enter` (or click **Send**) to run a request.

If Wayland has rendering issues, force X11:

```sh
env -u WAYLAND_DISPLAY cargo run -- examples/workspace
```

### Nix

A flake is included with the Rust toolchain and Linux GUI dependencies:

```sh
nix develop
cargo run -- examples/workspace

# Or build the package directly:
nix build
./result/bin/reqdeck examples/workspace
```

### Windows (MSVC)

Install [Rust via rustup](https://rustup.rs/) and **Visual Studio 2022 Build Tools** with the **Desktop development with C++** workload.

From PowerShell:

```powershell
cargo build --locked --release
.\target\release\reqdeck.exe .\examples\workspace
```

Use `cargo run -- examples/workspace` during development to keep console output attached.

### CLI (`reqdeck-cli`)

Run requests headlessly against the included sample workspace:

```sh
cargo run -p reqdeck-cli -- list --workspace examples/workspace
cargo run -p reqdeck-cli -- envs --workspace examples/workspace
cargo run -p reqdeck-cli -- run users.http --env dev --workspace examples/workspace --allow-scripts
```

See [`docs/cli.md`](docs/cli.md) for JSON output, `--max-body`, exit codes, script trust, and AI-agent usage.

## Contributing

Issues and pull requests are welcome!

### Workspace Layout

- `crates/reqdeck-core`: UI-agnostic domain logic (`.http` parser/formatter, variable resolution, HTTP client, OpenAPI import, safe file I/O, response formatting, QuickJS scripting, and the shared request runner). Keep this crate free of `egui`/`eframe` dependencies.
- `crates/reqdeck-egui`: desktop application built with `eframe`/`egui` (`wgpu`), producing the `reqdeck` binary.
- `crates/reqdeck-cli`: headless CLI runner producing the `reqdeck-cli` binary (`list`, `envs`, `run`).

### Core Principles

- Keep plain-text `.http` and `.env` files as the single source of truth—never persist expanded variables, secrets, or hidden `.reqdeck` metadata inside a workspace.
- Route workspace file operations through safe, atomic, lossless I/O (preserving line endings, BOMs, and permissions, and rejecting symlinks or path traversal).

### Running Checks

Root `Cargo.toml` sets `default-members = ["crates/reqdeck-egui"]`, so pass `--workspace` (or `-p reqdeck-core`) to include the core crate. Before opening a pull request, verify:

```sh
cargo fmt --check
cargo check -p reqdeck-core --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

All tests—including headless UI tests—run locally with loopback HTTP servers and require no display server or external network access.

## License

Licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option. Bundled third-party icon and font assets retain their respective licenses under `crates/reqdeck-egui/assets/`.
