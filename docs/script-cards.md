# Script Cards: implementation plan

Edit a request's `before` and `after` scripts inside its card, without leaving Cards view.

**Status:** all five steps are written.
**Design:** `reqdeck-ui.figcraft`, page **Card scripts**.

## What the user gets

The Body area of an expanded card becomes three tabs: **Body**, **Before send**, **After response**. The URL and headers stay visible above them.

| State | Behavior | Design frame |
|---|---|---|
| Script exists | A dot marks the tab. The editor shows the hook with its real line numbers. | `Card / Body tab`, `Card scripts / After response` |
| No script | The tab offers starters. On a request with no `# @name`, it says what the first edit will add. | `Card / No script yet` |
| Failed check | The line is highlighted, with the reason below. The tab shows "1 failed". | `Card / Failed check` |
| Hook the card can't edit | Read-only, with the reason and a link to the script file. | `Card / Shared function` |
| Script not saved | The edit is kept and sending is blocked. The user can discard the edit and reload. | `Card / Script not saved` |
| Insert menu | Lists only the snippets that fit the open tab. | `Insert / Before send`, `Insert / After response` |
| Collapsed card | `<>` marks a request that has a script. | `Card scripts / Request list` |

## Decisions

1. **The `.http.js` file stays the only source of truth.** The card edits part of that file. Nothing is stored elsewhere, and `.http` files stay compatible with other tools.
2. **When unsure, never write.** Any script shape we don't fully recognize is read-only in the card.
3. **Whole-file hooks stay in the script file.** `beforeEach`, `afterEach`, `onError`, and per-request `onError` get no tab. The card footer links to the file.
4. **Changing `# @name` in ReqDeck's Cards view also updates the matching `request("id")`.** Otherwise the script silently stops running. Raw view edits do not sync.
5. **Undo is per field.** An undo across both files is out of scope (see "Undo/redo across card edits" in `ROADMAP.md`).
6. **Workspace trust is unchanged.** Editing a script never trusts it. If scripts are off or untrusted, the tabs still edit and the footer says that scripts won't run.

## Hard part 1: two files open at once

`Workspace` holds one `buffer: Option<EditorBuffer>`. Add `script_buffer: Option<EditorBuffer>` for the paired sidecar only, not a general multi-file system.

**Lifecycle**

- Opening a `.http` file also loads its sidecar, if there is one. A sidecar that can't be loaded must not stop the `.http` file from opening; the tabs show the error.
- Opening the `.http.js` directly saves both buffers, then makes it the main buffer with no pair. The same file is never open twice.
- Apply the existing `MAX_SCRIPT_BYTES` limit (1 MiB), not only the general 8 MiB text cap.

**Saving**

- `Workspace::save()` covers both files, so its existing callers (send, file switch, environment switch, close) need no separate path.
- Check both files for outside changes before writing either one. Then write `.http`, then the sidecar.
- Two writes can't be atomic together. If the second fails, `save()` returns an error naming the file, the edit stays in memory, and sending is blocked.
- The unsaved-changes indicator and the close dialog must consider both buffers.

**Outside changes**

- Reuse `EditorBuffer::ensure_unchanged` and the conflict check in `EditorBuffer::save`.
- Add **Discard edit and reload** for the script. There is no in-place reload today: the current error tells the user to reopen the file.

**File actions**

- `prepare_file_action`, `refresh_file_ticket_after_save`, `rename_file`, `delete_file`, and the folder equivalents compare against the active buffer only. They must also handle the paired one.
- Renaming a `.http` file does not rename its sidecar today, and this plan keeps that. After a rename, look up the pair again under the new path.

## Hard part 2: editing one hook safely

### Finding hooks

New pure module `crates/reqdeck-core/src/script/hooks.rs`. It must build without the `scripting` feature.

```rust
pub enum HookSlot { Before, After }

pub enum HookLookup {
    /// `body` is the byte range between the hook's braces.
    Found { body: Range<usize>, params: Vec<String> },
    Missing { insert: InsertPoint },
    /// `at` is the byte offset of the code responsible.
    NotEditable { reason: NotEditableReason, at: usize },
}

pub enum InsertPoint {
    /// Inside an existing `request("id", { ... })`.
    InRequest { at: usize, needs_comma: bool },
    /// No registration for this id yet.
    NewRequest { at: usize },
}
```

Scan the file once into a `HookMap` holding every request's hooks, then look up by id and slot. Share the token walk with `check_static_hooks` and `inspect_request_hook_object` in `script/diagnostics.rs`, so the card and the diagnostics can't disagree.

| Script | Result |
|---|---|
| `after(res) { ... }` | Found |
| `after: (res) => { ... }`, `after: function (res) { ... }` | Found |
| `after: checkToken`, or an arrow function without braces | NotEditable |
| `async` hooks, repeated keys, duplicate request ids | NotEditable |
| `request("id", hooks)` with a variable, or `...shared` in the object | NotEditable |
| Computed ids, `request` inside a loop or function, or `request` aliased | NotEditable where the hook would otherwise be Missing |
| Unbalanced braces, or a slash that could be either a regex or division and would change the brace count | NotEditable for the whole file |

Uses of the name `request` inside a hook, such as `after(res, request)`, don't count as dynamic. Hooks run after registration has finished.

The computed-id row matters: reporting Missing there could insert a second registration, and duplicate ids are an error at run time.

**Second check on load:** hook finding is a strict allowlist, not a JavaScript parser. When `scripting` is enabled, also run the compile-only check that `diagnostics.rs` already has. If it reports a syntax error, treat the whole file as NotEditable.

- It proves only that the script is valid JavaScript, not that we found the right range. The allowlist and its tests still carry that.
- It returns no finding when it can't run (for example, if the runtime fails to start), so silence is not proof.
- Run it only when the `HookMap` is built, never while typing, or half-typed code would lock the editor.

### Keeping the position while typing

Half-typed code is often unbalanced, so searching again on every keystroke could pick the wrong end.

- Build the `HookMap` when the script is loaded.
- On a card edit, replace the body with `EditorBuffer::replace_byte_range`, move that hook's end, and shift **every later hook** by the same amount. Without this, one half-typed hook would break all the cards after it.
- Shift the map for **every change the card makes**, including inserting a hook and renaming an id. Rebuilding after an insert in one card would make the whole file read-only if another card is half-typed.
- `HookMap::set_body` does this for body edits, and refuses to write if the map is out of date. Step 4 adds inserting and step 5 adds renaming.
- Rebuild only when the text changes some other way, such as a reload or an edit in the script file itself. Detect this with `EditorBuffer::revision()`.
- If a script is saved while unbalanced, editing continues for as long as the file is open. After reopening it is read-only until fixed in the script file.

### Indentation and braces

Split the range between the braces into three parts:

| Part | Example | Shown in the card |
|---|---|---|
| Opening | the newline after `{` | No |
| Content | the code lines | Yes, without their shared indent |
| Closing | the last newline and the indent before `}` | No |

- Keep the opening and closing parts exactly as they are. Displayed line numbers then match the file.
- Strip the shared indent from the content for display and restore it on write. Blank lines stay blank.
- A hook on one line, such as `after(res) { check(res); }`, or an empty `{}` has no newlines to keep. Add them on the first edit that contains a newline or a `//` comment. Otherwise a trailing comment would swallow the closing brace. An empty hook gets them on its first edit.
- If the content contains a multi-line template literal, show it unchanged, because re-indenting would change the string. If one is typed in the card, its lines are written without the shared indent.
- Opening or focusing a tab must never modify the file.

### Creating and removing hooks

- **First edit on an unnamed request:** create a valid, unique id from the request title, add `# @name` to the `.http` text, then add the hook. Writing `.http` first means that a failure in between leaves only a harmless name.
- **No sidecar yet:** `create_sidecar_for_http` can't be reused as is, because it opens the new file in place of the `.http` file and scaffolds hooks for every request. `Workspace::create_hook` creates an empty sidecar, loads it as the paired buffer, and adds only this hook. The code itself is written on the next save.
- New hooks use `before(req, ctx)` and `after(res, req, ctx)`, so every snippet has the names it needs.
- **Emptied hook:** leave the empty hook in place. The tab shows starters and no dot.

## Editor in the tabs

Use the app's own `code_editor` for the hook tabs, not `egui::TextEdit` through `editor::show_slice` as the Body field does. It already has line numbers with a custom start, line markers, undo history, and snippet insertion. It also works with the existing JavaScript hover help and completion popup.

It needs these changes:

- **Its own text:** `code_editor::show` edits a whole `EditorBuffer`, so each open hook tab gets a small in-memory buffer holding only the displayed content. `EditorBuffer` has no constructor for this outside tests. This buffer is never saved; its edits go through `HookMap` into the script buffer.
- **Read-only mode:** still allows selecting and copying.
- **Height from content:** today it fills the available height. In a card it is as tall as its code, like the Body field, and the card list scrolls.
- **Completion per editor:** `CompletionPopupState` is keyed by file path, so two tabs on one script would clash. Key it by `egui::Id`.
- **Completion context:** completion reads the hook's header to recognize renamed parameters, such as `after(response)`. The tab's text has no header, so pass the parameter names in. Leave out top-level items such as `beforeEach`.

The Body tab keeps its current editor.

## Insert menu and starters

- Add `slots` to `SnippetTemplate` in `script/catalog.rs`: before, after, or both. Top-level snippets and directives have none and never appear in a card.
- Reuse `editor_snippets::show_insert_menu`. Popup ids are fixed today and must become unique per card.
- Starters are shortcuts to the same catalog entries: Set header, Set query, and Sign body; or Test response, Check time, and Save variable for After response.
- Snippets assume the names `req`, `res`, and `ctx`. If the hook's parameters don't include a name that a snippet needs, disable it and say why.

## Results in the card

- Read them from the `HookReport` already kept with each request's response. Don't store results a second time.
- `PanelResponseCache` can only `take` an entry, which removes it. Add a read-only `get` with the same signature check, so expanded cards that aren't active can show their own results. The active request's result is in `RequestSession::response`, not in the cache.
- `TestResult.location` and `ScriptError.location` give a file and line. Show a failure in a tab only if its line falls inside that hook. Other failures stay in the response's **Scripts** tab.
- Line numbers go stale once the script is edited. Hide the highlight and mark the result as from the last run until the next send.
- To detect that, `HookReport` carries a fingerprint of the script that ran, compared with the open script. It ignores the BOM and CRLF, which the editor buffer strips. Each test result also records its hook, so a tab counts only its own.
  - `is_dirty()` is not enough, because saving clears it while the results are still stale.
  - `EditorBuffer::revision()` is not enough either. Reopening a file gives it a new revision, so valid results would look stale.
- Never show secret values. Use the already masked report text.

## Build order

Each step is one pull request.

### 1. Hook locator (core only)

- [x] `script/hooks.rs`: `HookMap`, lookup, edit and shift
- [x] Fix nested template literals in `highlight/js.rs`
- [x] Share the token walk with `diagnostics.rs`, and add the compile-only check on load
- [x] Unit tests for every row in the table above, plus braces inside strings, comments, regexes, and template literals
- [x] `proptest` and Kani checks (see Testing)

### 2. Paired buffer and read-only tabs

- [x] `script` in `Workspace` (`script/paired.rs`): load, save, conflicts, file actions
- [x] Tabs in `cards/structured.rs`, with the open tab kept per `BlockId` in `cards/state.rs`
- [x] `code_editor`: read-only mode, height from content, in-memory buffer
- [x] `PanelResponseCache::get` and the script fingerprint on `HookReport`
- [x] Hooks shown read-only, with results, failed lines, `<>` markers, and the footer link

No script is written by the card in this step.

### 3. Edit existing hooks

- [x] `HookEdit { id, slot, body }`, collected while drawing the cards and applied with `Workspace::set_hook_body`
- [x] Hook tabs editable through `code_editor`, with completion keyed per editor and hover help
- [x] Indentation and brace handling, with a `proptest` for rule 4
- [x] Keep original line endings when lines are added or removed in the middle of a file (see Risks)
- [x] **Script not saved** state, with discard and reload
- [x] Unsaved-changes indicator and close dialog cover both files

### 4. Create hooks

- [x] Insert a missing hook or `request(...)` block, with a `proptest` for rule 5
- [x] Add `# @name` and create the sidecar on first edit
- [x] Starters and the filtered Insert menu

### 5. Rename and docs

- [x] Changing `# @name` in Cards view updates the script. If the new id is already registered, refuse and explain.
- [x] Update `docs/scripting.md`, `README.md`, and `ROADMAP.md`

The control is the `@name` label in the card header: click it to edit in place. Requests without a name have **Add @name** in the card's right-click menu. A rename also updates `{{<name>.response...}}` references in the same file, because they would break the same way. If two requests share a name by mistake, the script and references stay with the other one.

## Testing

**Must always hold**

1. Editing a hook leaves every byte outside its range identical.
2. For balanced edits, the shifted map equals a freshly built one.
3. Ranges always fall on UTF-8 character boundaries and inside the text.
4. Splitting and rejoining the opening, content, and closing parts without an edit returns the same text.
5. Inserting a hook leaves every other tracked hook pointing at the same text, even if one is unbalanced.

| Kind | Covers |
|---|---|
| `proptest` | Rules 1, 2, 4, and 5 over generated scripts, including CRLF and non-ASCII text |
| Kani | The range-shifting function: no overflow, ordering kept, bounds kept |
| Core unit tests | Save order, a failure on the second file, outside changes, file rename and delete |
| UI tests (`ui_tests/cards`, `ui_tests/scripts`) | Tabs, typing invalid code, a failed check, a blocked send, creating the first script, undo, results marked stale after an edit and a save |

Before each pull request, run the CI sequence in `AGENTS.md`, including `cargo check -p reqdeck-core --locked`, which catches code that wrongly depends on `scripting`.

## Risks

| Risk | Mitigation |
|---|---|
| Writing to the wrong part of a script | Read-only when unsure, rule 1 tests, and step 1 ships before any writing |
| A new code path saves or checks only one buffer | Keep all saving inside `Workspace::save()` and review every `buffer()` caller in step 2 |
| Changing `code_editor` breaks Raw view | New options default to today's behavior, and the existing `ui_tests/code_editor` tests must pass unchanged |
| Adding or removing lines changes line endings further down in a file that mixes CRLF and LF, because `EditorBuffer` remembered endings by line number. This affected every editor in the app. | Fixed in step 3: endings now follow their lines through each edit. |
| Slow typing in large files | Shift the map instead of re-scanning; reuse the existing editor caches |

## Out of scope

- Editing scripts in Raw view
- Tabs for whole-file hooks or per-request `onError`
- Shared helper files (see "Scripting V2" in `ROADMAP.md`)
- Renaming the sidecar together with its `.http` file
