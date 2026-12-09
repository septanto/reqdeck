# OpenAPI import

Posterman can turn an OpenAPI **3.0 or 3.1** specification into ready-to-run
`.http` files, grouped by tag, plus a matching environment file.

## Importing

1. Open the main menu (**Posterman ⌄** in the toolbar) and choose **Import…**.
2. **Spec file:** click **Browse…**, or type a path and click **Load**. Typing a
   path works even when no desktop file picker is available.
3. Check the preview: it shows the API title and version, how many endpoints were
   found, how many files they will become, and any **Warnings**.
4. **Target folder:** a workspace-relative folder. It defaults to a slug of the
   API title (for example `Petstore API` → `petstore-api`).
5. **Generate environment file** (on by default) creates `env/<name>.env`.
6. Click **Import**.

Limits and rules:

- Local `.yaml`, `.yml`, or `.json` files up to **8 MiB**. Importing from a URL
  is not supported yet.
- **Swagger 2.0** files are rejected with a message pointing you to OpenAPI
  3.0 / 3.1.
- Import saves your active buffer first, checks every destination against
  Posterman's no-overwrite, symlink, and workspace-containment rules, and only
  then writes. Existing files are never replaced — import into a fresh folder if
  you are re-importing (a diff-aware re-import is on the
  [roadmap](../ROADMAP.md)).
- After a successful import the Explorer and environment list refresh, the first
  generated `.http` file opens, and the new `.env` file is selected only if you
  had no environment selected.

## What gets generated

### `.http` files

- Endpoints are grouped by their **first tag**; the file name is a slug of the
  tag (`pets.http`). Untagged operations go to `default.http`. Colliding slugs
  get a numeric suffix.
- Each request becomes a `###` block with the operation summary as the title,
  the description as a comment, a method + `{{baseUrl}}`-prefixed URL, headers,
  and a body when the operation has one.
- **Path parameters** become `{{name}}` placeholders with example values
  declared as file variables.
- **Required query parameters** become active `?`/`&` continuation lines;
  **optional** ones are written as commented continuations so the request runs
  as-is and you can uncomment what you need:

  ```http
  ### List pets
  GET {{baseUrl}}/pets
    ?limit={{limit}}
    # &status=available
  ```

- **Request bodies** are synthesized from explicit examples, defaults/enums, or
  the schema (`allOf`, `oneOf`/`anyOf`, nullable types, and format hints are
  handled; `readOnly` properties are omitted).
- **Auth** is turned into placeholders, never real credentials:

  | Spec security scheme | Generated |
  |---|---|
  | HTTP bearer / OAuth2 / OpenID Connect | `Authorization: Bearer {{token}}` |
  | HTTP basic | `Authorization: Basic {{basicAuth}}` |
  | API key in header | `<Header-Name>: {{apiKey}}` |
  | API key in query | `?<name>={{apiKey}}` |
  | API key in cookie | cookie parameter `{{apiKey}}` |

  Put the real values in workspace-root `.env.local` (gitignored).

### `env/<name>.env`

```dotenv
# Generated from Petstore API (1.0.0)
baseUrl=https://api.example.com/v1

# Alternative servers:
# baseUrl=https://staging.example.com/v1

# Place secrets (such as token or apiKey) in workspace-root .env.local (gitignored).
```

- `baseUrl` comes from the **first** `servers` entry; alternatives are written as
  comments.
- Server URL template variables with defaults are substituted; those without
  defaults become empty `name=` lines you fill in.
- A **relative** server URL is prefixed with `http://localhost:8080` and a
  warning is shown — check it before sending.
- If the spec has no `servers`, you get `baseUrl=http://localhost:8080` and a
  note to update it.
- Secrets are never written into the environment file.

## `$ref` handling and warnings

- Local `#/...` JSON Pointer references are resolved, with guards against cycles
  and excessive depth.
- External or broken `$ref`s are reported as **non-fatal warnings** — the rest of
  the import still happens.
- Example bodies that contain `{{` are imported as-is but warned about, since
  Posterman treats `{{…}}` as a variable placeholder.

## After the import

1. Select the generated environment in the toolbar's **Environment** pill.
2. Copy your credentials into `.env.local`.
3. Send a request — remember that required path/query values are file variables
   at the top of each generated `.http` file, so tweak them there.
