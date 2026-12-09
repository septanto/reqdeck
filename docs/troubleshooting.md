# Troubleshooting & FAQ

## Sending problems

**"Undefined variable …" and nothing is sent**
Posterman refuses to send unresolved `{{placeholders}}`. Hover the placeholder to
see which layer should provide it. Check, in order: the `@var` declarations in
the file, the environment selected in the toolbar (it may be **None**), the
`.env.local` file, and finally your shell's environment — Posterman only sees
process variables that existed when it launched.
See [Variables & environments](variables-and-environments.md).

**Ctrl+Enter sent the wrong request**
In **Raw** view Posterman sends the block the cursor is in — put the cursor on
the title line, headers, or body of the request you want. In **Cards** view it
sends the active (focused) card. Remember that `###` starts a new block, and a
blank line starts the body.

**Nothing happens when I press Send**
Only one request runs at a time. Wait for the current one (or click **Cancel**)
and try again.

**The request timed out**
There is a 30-second total timeout and a 10-second connection timeout, and they
are not configurable yet. Click **Cancel** to stop a long request early.

**I got a 3xx and no follow-up request**
Redirects are shown, not followed. Read the `Location` header in the **Headers**
tab and send the next request yourself.

**My session/cookie is not kept between requests**
Cookies are not persisted. Send the `Cookie` header explicitly, or capture the
value with a [script](scripting.md) or a `# @name`
[response reference](requests.md#naming-requests-and-chaining-responses).

**Values with `&`, spaces, or quotes break my URL or JSON**
Variable values are inserted literally — no URL-encoding, no JSON escaping.
Encode them yourself, or use `url.encode()` / `req.setJson()` in a script.

**The selected environment disappeared**
Sending fails instead of silently switching environments. Use **Refresh** in the
Explorer, then pick an environment again.

## Response problems

**The body shows raw text instead of a pretty view**
The body was invalid, too deep, too large (pretty output is capped at 32 MiB), or
not UTF-8. The **format pill** shows what Posterman detected. For malformed
markup you still get highlighting; binary bodies get a hex preview.

**A JSON key seems missing**
Duplicate object keys can collapse in the pretty tree. Switch to **Raw** — it
always shows the exact received bytes.

**The response is cut off**
Response bodies are limited to 16 MiB. Script-visible bodies are capped at 8 MiB
(`res.truncated` tells you).

**My response vanished**
Posterman keeps only the latest response per request, in memory, and clears them
when you switch workspace or environment. There is no history or diff yet.

**I cannot find a value in a big response**
Use the magnifier filter — it narrows JSON/YAML keys and values, XML/HTML lines,
CSV/TSV rows, SSE events, and headers, with a live match count.

## File and workspace problems

**No folder picker appears**
Use main menu → **Open path…** and paste the folder path; it needs no desktop
services. On Linux you can also install a portal backend
(`xdg-desktop-portal-gtk`) or `zenity`.

**Wayland rendering looks wrong**
Force X11: `env -u WAYLAND_DISPLAY cargo run`.

**"File changed outside" / my save was refused**
The file changed on disk after Posterman loaded it. Copy your edits elsewhere
(the close dialog has **Copy buffer to clipboard**), reopen the file, and reapply
them.

**A file will not open**
Editable files must be UTF-8 text and at most 8 MiB. Binary files are not
editable.

**I cannot delete a folder**
Only empty folders can be deleted, and deletion is permanent — Posterman never
removes anything recursively.

**Rename or create failed**
Posterman never overwrites an existing target, rejects paths outside the
workspace, symlinks, `.git`/`.posterman` internals, and non-portable names
(Windows device names, reserved punctuation, trailing dots or spaces). Moves
must stay on the same filesystem.

**On Windows, my workspace will not open**
Use Windows paths such as `C:\Users\you\api`, not WSL `/mnt/c/...` paths.

## Script problems

**Scripts do not run**
Check, in order: the sidecar is named `<file>.http.js` next to the `.http` file;
the **`</>` Scripts** toggle in the toolbar is on; the workspace is trusted (the
first Send asks — choose **Trust scripts**, **Send without scripts**, **View
script**, or **Cancel**); and the **Scripts** tab shows no validation errors.

**A hook failed**
Open the **Scripts** tab: errors and failed `test()` blocks carry a clickable
`file:line` badge that jumps to the offending line. A `before` failure or
`req.abort()` means no request was sent; an `after` failure never hides the
response.

**My script cannot do X**
Scripts have no filesystem, network, module, or process access, cannot mutate the
response, and must be synchronous. They *can* read every workspace variable —
including `.env.local` secrets — and send those values by changing the request,
so only trust sidecars you have read. **Revoke script trust** in the workspace
menu (top-right chip) or main menu at any time.
Full details: [Scripts](scripting.md).

**I renamed a `.http` file and its script stopped working**
Posterman does not rename or delete sidecars automatically — it shows a reminder
in the dialog. Rename the `.http.js` file yourself.

## OpenAPI import problems

**"Swagger 2.0 is not supported"** — convert the spec to OpenAPI 3.0 or 3.1.

**Import refuses to write** — destinations are never overwritten. Import into a
new, empty folder (re-import diffing is on the [roadmap](../ROADMAP.md)).

**Warnings about `$ref`s** — external or broken references are reported and
skipped; everything else is still imported.

**`baseUrl` points at `localhost:8080`** — the spec's server URL was relative or
missing. Edit the generated `env/<name>.env`.

**Auth placeholders are empty** — the importer writes `{{token}}`,
`{{basicAuth}}`, or `{{apiKey}}` placeholders; put real values in
`.env.local`.

## FAQ

**Does Posterman send my data anywhere?**
Only to the URLs you write. There are no accounts, no telemetry, and no cloud
sync. The only file Posterman keeps outside your workspace is
`state.json` — see [Files & safety](files-and-safety.md).

**Can I keep using VS Code REST Client or IntelliJ HTTP Client?**
Yes. `.http` and `.env` files stay standard, and Posterman adds no hidden files
to your workspace.

**Can I commit my workspace to Git?**
Yes — that is the intended workflow. Add `.env.local` (and any local-only
environment files) to `.gitignore` yourself.

**Where do secrets go?**
In workspace-root `.env.local`. They are masked in hover previews and logs,
never written into `.http` files, and never cached to disk.

**Is there a CLI or CI runner?**
Not yet — see the [roadmap](../ROADMAP.md).

**Is there request history?**
No. Posterman keeps the latest response per request in memory for the session
only.

**Can I have multiple workspaces or tabs open?**
One workspace and one buffer at a time; switching workspaces autosaves first.

**Why did my shortcut not work?**
Shortcuts use **Ctrl** on Linux and Windows and **Cmd** on macOS; the UI shows
the label for your platform. A dialog or the finder can also capture keys —
press **Esc** first.

**How do I report a bug or request a feature?**
Check the [roadmap](../ROADMAP.md) first, then open an issue on the project's
repository. Include your platform, what you did, and what you expected.
