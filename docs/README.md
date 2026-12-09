# Posterman User Guide

Welcome! This folder is the **user documentation** for Posterman — a local-only,
file-based REST API client. It is written for people who want to *use* the app,
not build it.

If you are looking for build instructions, CI details, or the full feature
reference, see the [project README](../README.md). If you want to know what is
planned next, see the [roadmap](../ROADMAP.md).

## Start here

| Guide | What you will learn |
|---|---|
| [Getting started](getting-started.md) | Install, open a workspace, send your first request |
| [The interface](interface.md) | Tour of the toolbar, sidebar, editor, and response pane; every keyboard shortcut |
| [Writing requests](requests.md) | `.http` file syntax, sending, naming, and chaining requests |
| [Variables & environments](variables-and-environments.md) | `{{variables}}`, `env/*.env`, `.env.local` secrets, and how values are resolved |
| [Reading responses](responses.md) | Response tabs, formats (JSON, XML, YAML, CSV, SSE, images), filtering, and copying |
| [Scripts](scripting.md) | Pre-request and post-response JavaScript hooks (full guide with recipes) |
| [OpenAPI import](openapi-import.md) | Turn an OpenAPI 3.0 / 3.1 spec into ready-to-run `.http` files |
| [Files & safety](files-and-safety.md) | Saving, autosave, file operations, and what Posterman stores on your machine |
| [Troubleshooting & FAQ](troubleshooting.md) | Common problems and quick answers |

## The 60-second version

1. **Open a folder.** Posterman calls a folder a *workspace*; it is just a normal
   directory on your disk containing `.http` and `.env` files.
2. **Pick a `.http` file** in the Explorer sidebar on the left.
3. **Put the cursor inside a request** and press **Ctrl+Enter** (or click **Send**).
4. **Read the response** in the pane beside or below the editor.

That is the whole loop. Everything else — variables, environments, pins,
scripts, OpenAPI import — is optional and layered on top.

## What Posterman believes

- **Your files are the source of truth.** Requests live in plain `.http` files
  and settings in plain `.env` files. There is no database, no hidden project
  format, and no `.posterman` folder inside your workspace.
- **Local only.** No accounts, no sign-in, no telemetry, no cloud sync. Requests
  go straight from your machine to the server you name.
- **Compatible.** `.http` files stay compatible with VS Code REST Client and
  IntelliJ HTTP Client, so you are never locked in.
- **Honest about state.** The only things Posterman remembers between launches
  (last workspace, pinned requests, script trust) are kept in a small file
  *outside* your workspace — see [Files & safety](files-and-safety.md).
