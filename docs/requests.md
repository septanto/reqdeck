# Writing requests

Requests live in plain `.http` files. Anything you can write in VS Code REST
Client or IntelliJ HTTP Client works here too.

## Anatomy of an `.http` file

```http
# A file variable (optional — see the variables guide).
# Everything after "=" is the value, so do not add trailing comments here.
@userId = 1

### Get user
# @name get_user
GET https://api.example.com/users/{{userId}} HTTP/1.1
Accept: application/json
Authorization: Bearer {{token}}

### Create user
POST https://api.example.com/users
Content-Type: application/json

{ "name": "Ada" }
```

Reading it top to bottom: a **file variable**, a `###` **title** that starts a
new request, an optional `# @name` **ID**, the **request line**, **headers**,
then a blank line and the **body**.

Rules worth knowing:

- **Request line:** `METHOD URL [HTTP/version]`. The URL must be an absolute
  `http://` or `https://` URL. A bare URL line means `GET`. Accepted versions
  are `HTTP/1.0`, `HTTP/1.1`, `HTTP/2`, and `HTTP/2.0`. Standard methods
  (`GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `HEAD`, `OPTIONS`, `TRACE`,
  `CONNECT`) are upper-cased for you; custom methods such as `PROPFIND` are
  sent exactly as written.
- **Blocks:** `###` starts a new request, and the text after it names it. A
  request without a separator still works. Blank lines and comments before the
  request line are ignored.
- **Comments:** lines starting with `#` or `//` are ignored *among the headers*.
- **Headers:** `Name: value`, one per line. The same name may repeat.
- **Body:** the first blank line after the request/headers starts the body.
  Everything after it is sent **literally** — whitespace, `#` lines, and any
  final newline included. `###` still begins a new block.
- **Query continuations:** a line after the request line that starts with `?`
  or `&` is appended to the URL, which keeps long query strings readable. A
  commented continuation (`# &debug=true`) is inactive — uncomment it to enable
  the parameter:

  ```http
  GET https://api.example.com/search
    ?q=posterman
    &limit=25
    # &debug=true
  ```

- **Forgiving parsing:** a malformed block next to a valid one does not stop you
  from sending the valid one. A card with a parse error shows a badge so you can
  fix it later.

## Sending a request

- Put the cursor anywhere inside the block (title line, headers, or body) and
  press **Ctrl+Enter**, or click **Send** — on the card, in the editor header, or
  in the toolbar.
- Posterman **saves first**; if the save fails, nothing is sent.
- **Undefined variables stop the send** with an error naming the variable —
  values are never sent as literal `{{placeholders}}`.
- One request runs at a time, on a background thread. Keep editing and
  navigating; the response pane shows which workspace, file, request, and
  environment the response belongs to, even if you move away.
- **Timeouts:** 30 seconds in total, 10 seconds to connect. Click **Cancel** to
  stop early.
- Redirects are **shown, not followed**, cookies are not stored between
  requests, and TLS certificates are always verified.

## Editing requests

- **Cards view** gives each request a structured editor: method dropdown, URL
  field, headers table, and body editor. Changes are written straight back into
  the plain-text block, so the file stays a normal `.http` file.
- **Raw view** is a full-file text editor with line numbers and highlighting.
  Cards and Raw share one buffer — switch freely.
- **+ Request** appends a new block; **double-click a card title** to rename it;
  the pin icon pins the request to the sidebar.

## Naming requests and chaining responses

Add `# @name <id>` (or `// @name <id>`) in a request's preamble to give it an
ID. Running that request caches its response **in memory**, and other requests
can reference values from it — handy for a login token:

```http
### get token  (auth/login.http)
# @name getToken
POST {{baseUrl}}/oauth/token
Content-Type: application/json

{ "client_id": "{{clientId}}", "client_secret": "{{clientSecret}}" }
```

```http
# users.http — reference another file with a workspace-relative POSIX path:
@token = {{auth/login.http#getToken.response.body.access_token}}

# Same-file references omit the file prefix:
# @token = {{getToken.response.body.$.access_token}}

### List users
GET {{baseUrl}}/users
Authorization: Bearer {{token}}
```

Supported selectors:

| Selector | Value |
|---|---|
| `response.body.<path>` / `response.body.$.<path>` | JSON value at a dot path (`a.b`, `[0]`, `["quoted-key"]`); strings are unquoted |
| `response.headers.<Header-Name>` | Header value (case-insensitive) |
| `response.body` | Raw UTF-8 body |
| `response.status` | Numeric status code |

Good to know:

- Extracted values are inserted **literally** — they are never re-expanded as
  `{{templates}}`.
- The cache is bounded (32 entries / 32 MiB), never written to disk, and cleared
  when you switch workspace or environment. Manage it from the **Session (N)**
  popover in the toolbar.
- Entries are re-keyed or evicted when files and folders are renamed or deleted.
- Pin your `get token` request so refreshing it is one click from any file.
- Responses are cached only for requests you actually run — Posterman does not
  auto-run dependencies yet.

## Not supported yet

These are on the [roadmap](../ROADMAP.md), not in the app today:

- Multipart form data and binary request bodies
- cURL import/export
- Built-in auth helpers (Bearer/Basic/OAuth2 workflows)
- Per-request timeouts, proxies, redirect following, or custom TLS options
- Auto-running dependency requests for chaining

Use [scripts](scripting.md) for anything that needs computation before a
request (signing, dynamic query parameters, guards).
