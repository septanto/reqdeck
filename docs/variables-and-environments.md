# Variables & environments

Variables let you write a request once and point it at different servers,
accounts, or tokens.

## The four layers

Posterman resolves every `{{variable}}` from four sources. **Highest priority
first:**

| # | Layer | Where it lives | Typical use |
|---|---|---|---|
| 1 | **File variables** | `@name = value` lines in the `.http` file | Ids and values specific to that file |
| 2 | **Environment** | The selected `env/*.env` file | Base URLs and non-secret settings per environment |
| 3 | **Local secrets** | `.env.local` in the workspace root | Tokens and passwords that must never be committed |
| 4 | **Process environment** | Variables Posterman inherited at launch | CI-style configuration, shell exports |

A script can add a fifth, in-memory layer between file variables and the
environment — see [Scripts](scripting.md).

## File variables

```http
@userId = 1
@displayName = Ada

### Get user
GET {{baseUrl}}/users/{{userId}}
Authorization: Bearer {{token}}

### Create user
POST {{baseUrl}}/users
Content-Type: application/json

{ "name": "{{displayName}}" }
```

- Declarations may appear in the preamble of **any** block and share one
  file-wide scope. If a name is declared twice, the **later** one wins.
- Values are **literal**: quotes are kept, nothing is evaluated, and there are
  no trailing comments. `@greeting = "hi"` resolves to `"hi"` including quotes.
- A declaration inside a **body** or header value is ordinary text, not a
  variable.
- File variables win over everything else, which makes them a handy override
  while debugging.

## Environment files

Create `env/<name>.env` in your workspace and pick it in the **Environment** pill
in the toolbar:

```dotenv
# env/dev.env
baseUrl=http://localhost:3000
```

- The selector lists `env/*.env` files directly inside `env/` — even if they are
  gitignored.
- A workspace starts with **None** selected. `None` is not "no variables": file
  variables, `.env.local`, and process variables still apply.
- Supported syntax: blank lines, full-line `#` or `//` comments, and optional
  outer single or double quotes around a value.
- **Not** supported: `export`, shell command substitution, escape sequences, and
  inline comments (`a=b # c` sets `a` to `b # c`).
- An empty value (`token=`) deliberately overrides lower layers with an empty
  string.
- Values are re-read on **every send**, so edits take effect immediately.
  **Refresh** in the Explorer updates the list of available environments.
- If a selected environment file disappears, sending fails with an error rather
  than silently switching to another environment.

## Secrets

Keep credentials in a workspace-root `.env.local`:

```dotenv
token=your-local-secret
```

Add `.env.local` to your workspace's `.gitignore` yourself — Posterman never
modifies ignore files. (The bundled `examples/workspace/.env.local.example`
shows the pattern; copy it to `.env.local` and fill it in.)

Posterman treats these values carefully:

- Substitution happens at send time only. Expanded secrets are **never** written
  back into your `.http` files or cached to disk.
- Hovering a `{{variable}}` shows which layer provides it, and values coming
  from `.env.local` (and secret-named process or script variables) stay
  **masked** in the preview.
- Error messages name variables and line numbers, never secret values.
- Script logs apply best-effort masking of secret values.

> **Important:** the environment and `.env.local` layers are ordinary files in
> your workspace. If a `.http.js` script is trusted, it can read them and send
> them anywhere — see [Scripts](scripting.md).

## Using `{{variables}}`

- Placeholders work in the **method, URL, header names and values, and body**.
- Values are inserted **literally**: there is no automatic URL-encoding and no
  JSON escaping. Encode values yourself (or use `url.encode()` in a script) when
  a value may contain `&`, `?`, quotes, or newlines.
- Placeholders may be **nested** inside variable values (up to 32 levels).
- Before any network request is made, Posterman checks for missing variables,
  malformed declarations, reference cycles, and runaway expansion, and reports
  the variable or line that caused it.
- Files and expanded values are bounded to 8 MiB.
- Paths that escape the workspace are rejected.

## Inspecting a variable

Hover any `{{variable}}` placeholder in Cards or Raw view. A tooltip shows:

- the **winning layer** — `file`, `env/*.env`, `.env.local`, or `process`;
- the **resolved value**, masked when it comes from a secret source.

This is the fastest way to answer "why is this URL wrong?" — you can see both
which layer won and what it produced.

## Switching environments

Changing the environment in the toolbar saves your buffer first, then clears
in-memory session state (cached `# @name` responses and script variables) so
nothing leaks between environments. Responses already on screen are discarded
with a notice, and a request that is already running keeps the snapshot it
started with.

## Common recipes

**Different base URL per environment**

```dotenv
# env/dev.env
baseUrl=http://localhost:3000

# env/prod.env
baseUrl=https://api.example.com
```

**A token that is never committed**

```dotenv
# .env.local  (gitignored)
token=eyJhbGciOi...
```

```http
GET {{baseUrl}}/me
Authorization: Bearer {{token}}
```

**Per-file override while debugging**

```http
@baseUrl = http://127.0.0.1:8080
```

**Token from another request** — see
[chaining responses](requests.md#naming-requests-and-chaining-responses).
