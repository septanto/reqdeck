# Reading responses

The response pane shows the result of the request you are looking at: the active
card in Cards view, or the block under the cursor in Raw view.

## What the header tells you

- **Status** — `200 OK`, `404 Not Found`, and so on. HTTP 4xx and 5xx are normal
  responses, not network errors, so their bodies are shown like any other.
- **Elapsed time** — measured through the end of the body download.
- **Body size** — the byte count of the original body.
- **Format pill** — the response format Posterman detected (see below).
- **Cached as `@id`** — appears when the request has a `# @name`, meaning its
  response is available for [chaining](requests.md#naming-requests-and-chaining-responses).

## Tabs

| Tab | Contents |
|---|---|
| **Body** | The rendered response, with **Raw** and **Copy** controls |
| **Headers (N)** | Response headers, with their own filter box |
| **Scripts** | Hook timings, `test()` results, warnings, logs, and clickable `file:line` errors — see [Scripts](scripting.md) |

## Formats and renderers

Posterman picks a renderer from the response `Content-Type`, falling back to
sniffing the body when the header is missing or unhelpful. The **format pill**
next to the Body tab shows what was detected.

| Format | How it is shown |
|---|---|
| **JSON** | Foldable, filterable tree with syntax highlighting. Right-click a row for **Copy selection**, **Copy value**, **Copy key**, **Copy path**, or **Copy response ref** (a ready-made `{{name.response.body.…}}` expression). |
| **YAML** | The same foldable tree. Multi-document streams become an array; non-string keys are stringified. |
| **XML / HTML** | Pretty-printed with syntax highlighting and collapsible elements. HTML is handled leniently; malformed or non-UTF-8 markup stays raw but highlighted. |
| **CSV / TSV** | A virtualized table (bounded to 20,000 rows and 256 columns). |
| **Server-Sent Events** | A per-event list showing `comment`, `id`, and `retry` metadata (bounded to 10,000 events). |
| **PNG / JPEG / WebP / SVG** | An inline image preview. |
| **Binary / anything else** | A bounded hex preview. |

**Raw** switches to the exact text received, and **Copy** copies whatever is
currently displayed — pretty view or raw.

## Filtering and folding

- The **magnifier** opens an inline filter with a live match count. It narrows
  JSON/YAML keys and values, XML/HTML lines, CSV/TSV rows, SSE events, and
  response headers.
- **Expand all / Collapse all** work on JSON, YAML, and markup trees.
- The **word wrap** toggle switches long lines between wrapping and horizontal
  scrolling.

## Fidelity: pretty is a view, not a rewrite

Everything Posterman does to a response is display-only:

- The **raw view and copied payloads always reflect the original bytes**.
- JSON member order and arbitrary-precision numbers are preserved.
- Duplicate object keys may collapse in the pretty tree; **Raw** keeps them.
- If output would be invalid, too deep, or too large, Posterman falls back to
  raw text rather than showing something wrong.
- Nothing is written to disk.

## Limits

| Limit | Value |
|---|---|
| Response body | 16 MiB |
| Pretty-printed output | 32 MiB (falls back to raw beyond that) |
| Total request timeout | 30 s |
| Connection timeout | 10 s |
| Script-visible body | 8 MiB (`res.truncated` is set above that) |

## Errors and cancellation

- A failed request (connection refused, DNS failure, timeout, TLS error) shows
  an error banner with **Copy error** and **Dismiss**. The **Scripts** tab still
  runs `after` hooks with `res === null` and the message in `ctx.error`.
- While a request is in flight, click **Cancel** to stop it immediately —
  including a hung script.
- Redirects are **shown, not followed automatically**, and cookies are not
  persisted between requests. TLS certificates are always verified.
- A response remembers the workspace, file, request, and environment it came
  from, so you can navigate away while it is still running.

## Session response cache

- Posterman keeps the **last response for each request** in memory for the
  session, so switching between cards does not lose results.
- Responses for `# @name` requests are additionally available for chaining and
  in the **Session (N)** toolbar popover.
- All of it is **memory only**. It is cleared when you switch workspace or
  environment, and nothing is persisted.
- Only the latest response per request is kept — there is no history or diff
  yet (see the [roadmap](../ROADMAP.md)).
