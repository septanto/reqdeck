# ReqDeck CLI (`reqdeck-cli`)

`reqdeck-cli` runs plain-text `.http` requests from a terminal, CI pipeline, or AI coding agent using the same `reqdeck-core` parser, layered variable resolution, `# @name` response chaining, and QuickJS-NG sidecar scripts as the ReqDeck desktop app.

- **Read-only**: `reqdeck-cli` never edits workspace files and never modifies user-local `state.json`.
- **Explicit environments**: `--env` is always opt-in; the GUI's last selected environment is never reused.
- **No async runtime**: pure synchronous execution backed directly by `reqdeck-core`.

## Commands

```sh
reqdeck-cli list [FILE] [--workspace DIR] [--json]
reqdeck-cli envs [--workspace DIR] [--json]
reqdeck-cli run FILE [--name NAME]... [--index N]... [--env ENV]
                     [--workspace DIR] [--allow-scripts | --no-scripts]
                     [--fail-on-http-error] [--json] [--max-body BYTES]
                     [--show-secrets]
```

- `--workspace DIR` defaults to the current directory (`.`).
- `FILE` is workspace-relative (e.g., `users.http`, `auth/login.http`, or `./users.http`).
- `run FILE` without `--name` or `--index` runs every request block in the file sequentially in one session.
- `--name` and `--index` (1-based) can be repeated to run a specific sequence in one session (for example, `--name login --name get-user`), but cannot be mixed. All selectors are validated before the first request is sent.
- `--env ENV` accepts a stem (`dev`) or workspace-relative path (`env/dev.env`) discovered under `env/`.

## Output & Secret Masking

- **Text mode** (default): prints one summary line per request (`METHOD name -> STATUS (ms)`), followed by `test()` checks, script errors, and transport/prepare errors. Single-request runs also print the response body (non-UTF-8 bodies print a `<binary body: N bytes, content-type: ...>` summary).
- **JSON mode (`--json`)**: prints a single JSON document with `"schema_version": 1` on `stdout`. Warnings and progress go to `stderr` so `stdout` stays cleanly parseable by `jq` or scripts.
  - `script_errors` lists every hook that threw (`phase`, `message`, `location`), even when the step's `status` is `checks_failed`.
  - Reports keep a limited number of checks, logs, and warnings per step. `checks_truncated`, `logs_truncated`, and `warnings_truncated` say when some were dropped. `checks_passed` and `checks_failed` always count every check, and a dropped failure still fails the run.
- **Progress**: when a run has several requests, each one is reported on `stderr` as soon as it finishes, such as `[1/2] GET Login -> 200`. Full results are printed at the end.
- **`--max-body BYTES`**: caps each printed response body to `BYTES` on a UTF-8 character boundary (or raw bytes before base64 encoding for non-UTF-8 bodies) and reports the full `body_bytes` and `body_truncated`. Request chaining (`# @name`) and scripts always see the full, untruncated body.
- **Masking**: by default, known secret values (from `env/*.env`, script session variables, and accessed `$env.*`) are masked with `***` in URLs, headers, diagnostics, warnings, logs, and errors, and sensitive response headers (`Authorization`, `Cookie`, `Set-Cookie`, `X-API-Key`, etc.) are redacted. URL-encoded copies are masked too, and a value known from one step is masked in every step of the run. Other transformations, such as base64, are not recognized. Pass `--show-secrets` to disable masking.
- **Response bodies**: bodies are printed as received and are **not** masked, so newly issued tokens (such as an `access_token` returned by a login response) remain visible.

## Exit Codes

| Code | Meaning |
|---:|---|
| `0` | Every executed step passed (including HTTP 4xx/5xx unless `--fail-on-http-error` is set) |
| `1` | A `test()` check failed, a script hook errored or called `req.abort()`, or an HTTP response had status `>= 400` with `--fail-on-http-error` |
| `2` | Bad CLI usage, missing/invalid workspace or environment, unknown/ambiguous selector, untrusted sidecar script, or request preparation error |
| `3` | HTTP transport / network failure |
| `130` | Cancelled (`Ctrl-C` / `SIGINT`). The first `Ctrl-C` stops the run and prints the results so far; a second exits immediately |

## Script Trust

When a `.http` file has a paired `<file>.http.js` sidecar:

- `--allow-scripts` runs sidecar scripts for **that invocation only** and is never saved to `state.json`.
- `--no-scripts` skips sidecar scripts and emits a warning on `stderr`.
- With neither flag, `reqdeck-cli` checks read-only workspace trust from `state.json` (previously granted in the GUI). If the workspace is not trusted, `reqdeck-cli` exits with code `2` and prompts you to pass `--allow-scripts` or `--no-scripts`.

## Using with AI Coding Agents

Shell-capable coding agents can run `.http` requests directly with `reqdeck-cli` without an MCP server. Paste this snippet into a project's `AGENTS.md` (or agent instructions):

```markdown
## API requests (`reqdeck-cli`)
- Discover requests and environments first: `reqdeck-cli list --json` and `reqdeck-cli envs --json`.
- Run requests with `--json --max-body 8192` so output stays structured and bounded.
- Chain dependent requests in one session by repeating `--name`: `reqdeck-cli run auth.http --env dev --name login --name profile --json --max-body 8192`.
- Ask the user before passing `--allow-scripts`, `--show-secrets`, or selecting a production environment.
```

> **Security note:** CLI flags are ergonomics and guardrails, not a security boundary—an agent with shell access can pass `--allow-scripts` or `--show-secrets` itself, or read workspace files directly. Always use test/sandbox credentials in agent workspaces and enforce command approval through your agent's own shell permissions. Remember that response bodies are not masked, so tokens returned by login endpoints will appear in output.
