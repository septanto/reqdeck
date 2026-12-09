# Getting started

This guide takes you from a fresh install to a successful API call in a few
minutes.

## 1. Get Posterman

Posterman is a desktop app for **Linux / WSLg** and **native x64 Windows**.

- **Build it yourself (Linux / WSLg):** you need Rust 1.100.1 or newer and a
  graphical session, then run `cargo run` in the project folder.
- **Build it yourself (Windows):** install Rust via
  [rustup](https://rustup.rs/) plus the Visual Studio 2022 Build Tools, then run
  `cargo build --locked --release` and launch `target\release\posterman.exe`.
- **Nix users:** `nix develop` (or `direnv allow`) gives you a ready toolchain;
  `nix build` produces `./result/bin/posterman`.

Full, copy-pasteable build instructions for every platform live in the
[project README](../README.md). You can also pass a workspace folder on the
command line so the app opens it immediately:

```sh
cargo run -- examples/workspace
```

## 2. Open a workspace

A **workspace** is an ordinary folder. Posterman shows its text files in the
Explorer sidebar and remembers the last one you opened.

- **Ctrl+O** (or main menu → **Open folder…**) opens the desktop folder picker.
- If no picker appears — common on minimal Linux setups — use main menu →
  **Open path…** and type or paste the folder path. This always works.
- **Ctrl+B** hides or shows the sidebar.

Any folder works. The bundled `examples/workspace` is a small sandbox with
`users.http`, an `auth/` folder, an example sidecar script, and an example
secrets file (`.env.local.example`).

## 3. Send your first request

1. In the Explorer, click **+ New file** (or right-click a folder →
   **New file here…**) and create `hello.http`.
2. Type a request:

   ```http
   ### Get a user
   GET https://jsonplaceholder.typicode.com/users/1
   Accept: application/json
   ```

3. Put the cursor anywhere in that block and press **Ctrl+Enter** — or click
   **Send** on the card, or the **Send** button in the toolbar.

Posterman saves the file first, sends the request in the background, and shows
the response in the pane next to (or below) the editor. While a request is in
flight you can keep editing and navigating; click **Cancel** in the response
pane to stop it.

> If the URL needs no variables, you are done. If Posterman reports an
> *undefined variable*, that request uses `{{placeholders}}` — see the next
> step.

## 4. Add an environment (optional)

Most real requests use `{{variables}}` so you can point them at different
servers. The bundled `examples/workspace/users.http`, for example, calls
`{{baseUrl}}/users/{{userId}}`.

1. Create a folder named `env` (right-click in the Explorer → **New folder…**).
2. Create `env/dev.env` inside it with ordinary `NAME=value` lines:

   ```dotenv
   baseUrl=https://jsonplaceholder.typicode.com
   ```

3. Open the **Environment** pill in the toolbar and choose **dev**.

Environment values are re-read on every send, so editing `dev.env` takes effect
immediately. Secrets belong in a workspace-root `.env.local` file that you add
to `.gitignore` yourself — see
[Variables & environments](variables-and-environments.md).

## 5. Try a few things

- Switch between **Cards** and **Raw** in the editor header. Raw shows the file
  as plain text; **Ctrl+Enter** sends whichever request the cursor is in.
- Hover a `{{variable}}` placeholder to see which layer provides it and what it
  resolves to.
- Click **Raw** in the response pane to see the exact bytes received, or the
  magnifier to filter a large body.
- Press **Ctrl+P** to fuzzy-search files in the workspace.
- Pin a request (pin icon on a card) to keep it in the **PINNED** section of the
  sidebar for one-click access from any file.

## 6. Where to go next

- Write your own requests → [Writing requests](requests.md)
- Avoid repeating URLs and tokens → [Variables & environments](variables-and-environments.md)
- Understand every panel and shortcut → [The interface](interface.md)
- Automate signing, assertions, and token capture → [Scripts](scripting.md)
- Start from an existing API spec → [OpenAPI import](openapi-import.md)
