use super::*;

fn key_press(h: &mut Harness<'_, ReqDeckApp>, key: egui::Key, modifiers: egui::Modifiers) {
    h.event(egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    });
    h.run_steps(2);
}

fn cmd_mod() -> egui::Modifiers {
    egui::Modifiers {
        command: true,
        ctrl: true,
        ..Default::default()
    }
}

#[test]
fn raw_editor_typing_selection_clipboard_and_undo_redo() {
    let dir = workspace(&[("api.http", "GET https://api.test\n")]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");
    click(&mut h, "Raw");

    // Focus the retained editor and let focus lock settle.
    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);

    // Move to end of document and type a header line with Enter + Tab + text.
    key_press(&mut h, egui::Key::End, cmd_mod());
    h.event(egui::Event::Text("X-A: 1".into()));
    h.run_steps(2);
    key_press(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    key_press(&mut h, egui::Key::Tab, egui::Modifiers::NONE);
    h.event(egui::Event::Text("ok".into()));
    h.run_steps(2);
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "GET https://api.test\nX-A: 1\n  ok"
    );

    // Undo removes the coalesced "  ok" typing group, then redo restores it.
    key_press(&mut h, egui::Key::Z, cmd_mod());
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "GET https://api.test\nX-A: 1\n"
    );
    let cmd_shift = egui::Modifiers {
        shift: true,
        ..cmd_mod()
    };
    key_press(&mut h, egui::Key::Z, cmd_shift);
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "GET https://api.test\nX-A: 1\n  ok"
    );

    // Select all and paste CRLF text -> normalized in memory, saved via Ctrl+S.
    key_press(&mut h, egui::Key::A, cmd_mod());
    h.event(egui::Event::Paste(
        "POST https://api.test/new\r\nX-Test: yes\r\n".into(),
    ));
    h.run_steps(2);
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "POST https://api.test/new\nX-Test: yes\n"
    );

    key_press(&mut h, egui::Key::S, cmd_mod());
    assert!(!h.state().workspace.buffer().unwrap().is_dirty());
    assert_eq!(
        fs::read_to_string(dir.path().join("api.http")).unwrap(),
        "POST https://api.test/new\nX-Test: yes\n"
    );
}

#[test]
fn raw_editor_preserves_per_file_undo_history_across_file_switches_and_rename() {
    let dir = workspace(&[
        ("a.http", "GET https://api.test/a\n"),
        ("b.http", "GET https://api.test/b\n"),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "a.http");
    click(&mut h, "Raw");

    // Edit a.http
    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    key_press(&mut h, egui::Key::End, cmd_mod());
    h.event(egui::Event::Text("# edited-a".into()));
    h.run_steps(2);
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "GET https://api.test/a\n# edited-a"
    );

    // Switch to b.http and edit it too (auto-saves a.http on switch).
    click(&mut h, "b.http");
    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    key_press(&mut h, egui::Key::End, cmd_mod());
    h.event(egui::Event::Text("# edited-b".into()));
    h.run_steps(2);

    // Switch back to a.http and undo -> a.http's own undo history is still intact.
    click(&mut h, "a.http");
    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    key_press(&mut h, egui::Key::Z, cmd_mod());
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "GET https://api.test/a\n"
    );

    // Save a.http, rename it to a_renamed.http via Explorer context menu, and redo!
    key_press(&mut h, egui::Key::S, cmd_mod());
    h.get_by_role_and_label(Role::Button, "a.http")
        .click_secondary();
    h.run_steps(3);
    popup_item(&mut h, "Rename…");
    key_press(&mut h, egui::Key::A, cmd_mod());
    h.event(egui::Event::Text("a_renamed.http".into()));
    h.run_steps(2);
    key_press(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    h.run_steps(4);

    assert_eq!(
        h.state().workspace.buffer().unwrap().path(),
        Path::new("a_renamed.http")
    );
    assert!(
        h.state()
            .code_editors
            .contains_key(Path::new("a_renamed.http"))
    );
    assert!(!h.state().code_editors.contains_key(Path::new("a.http")));

    // Redo restores "# edited-a" on the renamed file!
    let cmd_shift = egui::Modifiers {
        shift: true,
        ..cmd_mod()
    };
    key_press(&mut h, egui::Key::Z, cmd_shift);
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "GET https://api.test/a\n# edited-a"
    );
}

#[test]
fn raw_editor_word_wrap_toggle_and_hover_tooltips() {
    let dir = workspace(&[
        (
            "vars.http",
            "@base = https://api.test\nGET {{base}}/items\n",
        ),
        (
            "vars.http.js",
            "beforeEach((req) => {\n  req.setHeader(\"X-A\", \"1\");\n});\n",
        ),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "vars.http");
    click(&mut h, "Raw");

    // Hover `{{base}}` on line 2 in unwrapped mode.
    let input_rect = h.get_by_role(Role::MultilineTextInput).rect();
    h.hover_at(egui::pos2(input_rect.min.x + 55.0, input_rect.min.y + 30.0));
    h.run_steps(4);
    assert!(
        h.query_by_label("from this file").is_some(),
        "Raw editor should show variable hover tooltip when unwrapped"
    );

    // Toggle word wrap on and verify variable tooltip still works.
    click_in_menu(&mut h, EDITOR_MENU, "Wrap lines");
    assert!(h.state().prefs.editor_word_wrap);
    let input_rect = h.get_by_role(Role::MultilineTextInput).rect();
    h.hover_at(egui::pos2(input_rect.min.x + 55.0, input_rect.min.y + 30.0));
    h.run_steps(4);
    assert!(
        h.query_by_label("from this file").is_some(),
        "Raw editor should show variable hover tooltip when word-wrapped"
    );

    // Switch to JS sidecar and hover `beforeEach` on line 1.
    h.get_all_by_label("vars.http.js")
        .next()
        .expect("vars.http.js button")
        .click();
    h.run_steps(3);
    let js_rect = h.get_by_role(Role::MultilineTextInput).rect();
    h.hover_at(egui::pos2(js_rect.min.x + 30.0, js_rect.min.y + 8.0));
    h.run_steps(4);
    assert!(
        h.query_by_label("beforeEach((req, ctx) => { ... })")
            .is_some(),
        "Raw editor should show JS API hover tooltip on beforeEach"
    );
}

#[test]
fn raw_editor_js_snippet_insertion_selects_placeholder_and_undoes_cleanly() {
    let dir = workspace(&[
        (
            "api.http",
            "### Users\n# @name users\nGET https://api.test/users\n",
        ),
        ("api.http.js", "beforeEach((req) => {\n  \n});\n"),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http.js");

    // Place cursor after the two spaces on line 2.
    let target_byte = "beforeEach((req) => {\n  ".len();
    {
        let buffer = h.state().workspace.buffer().unwrap();
        let path = buffer.path().to_path_buf();
        let jump_char = reqdeck_core::code_editor::byte_to_char_index(buffer.text(), target_byte);
        let state = h.state_mut();
        state.workspace.set_cursor_index(jump_char);
        if let Some(ed) = state.code_editors.get_mut(&path) {
            ed.selection = reqdeck_core::code_editor::Selection::collapsed(target_byte);
        }
    }
    h.run_steps(2);

    // Open API reference popover and insert `req.setHeader(...)` (selects placeholder token).
    click_in_menu(&mut h, "Insert", "API reference…");
    h.state_mut().js_api_ref_filter = "setHeader".into();
    h.run_steps(2);
    click(&mut h, "Insert req.setHeader(name, value)");

    let text = h.state().workspace.buffer().unwrap().text().to_owned();
    assert!(
        text.contains("req.setHeader("),
        "expected req.setHeader snippet inserted, got:\n{text}"
    );
    let sel = h
        .state()
        .code_editors
        .get(Path::new("api.http.js"))
        .unwrap()
        .selection;
    assert!(
        !sel.is_empty(),
        "inserted snippet should select its placeholder token"
    );

    // Single Ctrl+Z undoes the entire inserted snippet cleanly.
    key_press(&mut h, egui::Key::Z, cmd_mod());
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "beforeEach((req) => {\n  \n});\n"
    );
}

#[test]
fn raw_editor_large_file_virtualization_and_ime_commit() {
    let mut large = String::with_capacity(420_000);
    for i in 0..20_000 {
        large.push_str(&format!("GET https://api.test/item/{i}\n"));
    }
    let dir = workspace(&[("huge.http", &large)]);
    let mut h = harness(dir.path());
    click(&mut h, "huge.http");
    click(&mut h, "Raw");

    let (cached_before, shapes_before) = {
        let ed = h.state().code_editors.get(Path::new("huge.http")).unwrap();
        (ed.cache.cached_line_count(), ed.cache.shape_count)
    };
    assert!(
        cached_before > 0 && cached_before < 120,
        "20k-line file should only cache visible lines, got {cached_before}"
    );
    assert!(
        shapes_before > 0 && shapes_before < 120,
        "20k-line file should only shape visible lines, got {shapes_before}"
    );

    // Focus editor at line 1 inside visible viewport and perform IME preedit + commit.
    let editor_rect = h.get_by_role(Role::MultilineTextInput).rect();
    let click_pos = egui::pos2(editor_rect.min.x + 20.0, editor_rect.min.y + 10.0);
    h.event(egui::Event::PointerMoved(click_pos));
    h.event(egui::Event::PointerButton {
        pos: click_pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(1);
    h.event(egui::Event::PointerButton {
        pos: click_pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(2);
    key_press(&mut h, egui::Key::Home, cmd_mod());
    h.event(egui::Event::Ime(egui::ImeEvent::Preedit {
        text: "café".into(),
        active_range_chars: None,
    }));
    h.run_steps(2);
    assert_eq!(
        h.state()
            .code_editors
            .get(Path::new("huge.http"))
            .unwrap()
            .ime_preedit
            .as_deref(),
        Some("café")
    );
    h.event(egui::Event::Ime(egui::ImeEvent::Commit("# café\n".into())));
    h.run_steps(2);

    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .starts_with("# café\nGET https://api.test/item/0\n")
    );
    let shapes_after = h
        .state()
        .code_editors
        .get(Path::new("huge.http"))
        .unwrap()
        .cache
        .shape_count;
    assert!(
        shapes_after < shapes_before + 60,
        "editing line 1 in a 20k-line file must not shape off-screen lines: before={shapes_before}, after={shapes_after}"
    );
}

#[test]
fn external_cards_edit_clears_stale_raw_undo_history_without_corruption_or_panic() {
    let dir = workspace(&[("api.http", "### Req\nGET https://api.test/a\nX: 1\n")]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");
    click(&mut h, "Raw");

    // Type "Y" at the end of the file in Raw mode.
    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    key_press(&mut h, egui::Key::End, cmd_mod());
    h.event(egui::Event::Text("Y".into()));
    h.run_steps(2);
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "### Req\nGET https://api.test/a\nX: 1\nY"
    );

    // Simulate an external buffer edit (e.g., Cards view shortening or shifting text).
    h.state_mut()
        .workspace
        .buffer_mut()
        .unwrap()
        .edit_text(|t| *t = "### Req\nGET /x\nX: 1\n".into());
    h.run_steps(2);

    // Pressing Ctrl+Z back in Raw must NOT panic or delete unrelated bytes from `X: 1`.
    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    key_press(&mut h, egui::Key::Z, cmd_mod());
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "### Req\nGET /x\nX: 1\n"
    );
}

#[test]
fn raw_editor_js_ergonomics_auto_indent_pairs_comments_and_undo() {
    let dir = workspace(&[("api.http.js", "beforeEach((req) => ")]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http.js");

    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    key_press(&mut h, egui::Key::End, cmd_mod());

    // Typing '{' auto-closes to '{}' with caret inside.
    h.event(egui::Event::Text("{".into()));
    h.run_steps(2);
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "beforeEach((req) => {}"
    );

    // Enter performs smart brace split with 2-space inner indent.
    key_press(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "beforeEach((req) => {\n  \n}"
    );

    // Auto-close '(' + overtype ')' skips over instead of duplicating.
    h.event(egui::Event::Text("log".into()));
    h.run_steps(2);
    h.event(egui::Event::Text("(".into()));
    h.run_steps(2);
    h.event(egui::Event::Text("1".into()));
    h.run_steps(2);
    h.event(egui::Event::Text(")".into()));
    h.run_steps(2);
    h.event(egui::Event::Text(";".into()));
    h.run_steps(2);
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "beforeEach((req) => {\n  log(1);\n}"
    );

    // Ctrl+/ toggles JS line comment, and Ctrl+Z undoes cleanly.
    key_press(&mut h, egui::Key::Slash, cmd_mod());
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "beforeEach((req) => {\n  // log(1);\n}"
    );
    key_press(&mut h, egui::Key::Slash, cmd_mod());
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "beforeEach((req) => {\n  log(1);\n}"
    );
    key_press(&mut h, egui::Key::Z, cmd_mod());
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "beforeEach((req) => {\n  // log(1);\n}"
    );
    key_press(&mut h, egui::Key::Z, cmd_mod());
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "beforeEach((req) => {\n  log(1);\n}"
    );

    // Backspace between an empty auto-closed pair deletes both characters.
    key_press(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    h.event(egui::Event::Text("[".into()));
    h.run_steps(2);
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "beforeEach((req) => {\n  log(1);\n  []\n}"
    );
    key_press(&mut h, egui::Key::Backspace, egui::Modifiers::NONE);
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "beforeEach((req) => {\n  log(1);\n  \n}"
    );
}

#[test]
fn raw_editor_multiline_tab_shift_tab_and_http_comment_toggle() {
    let dir = workspace(&[("api.http", "GET https://api.test\nX-A: 1\nX-B: 2")]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");
    click(&mut h, "Raw");

    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);

    // Select all -> Tab indents all lines, Shift+Tab outdents them.
    key_press(&mut h, egui::Key::A, cmd_mod());
    key_press(&mut h, egui::Key::Tab, egui::Modifiers::NONE);
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "  GET https://api.test\n  X-A: 1\n  X-B: 2"
    );
    key_press(&mut h, egui::Key::Tab, egui::Modifiers::SHIFT);
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "GET https://api.test\nX-A: 1\nX-B: 2"
    );

    // Ctrl+/ comments all HTTP lines with `# `, and Ctrl+Z reverts in one step.
    key_press(&mut h, egui::Key::Slash, cmd_mod());
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "# GET https://api.test\n# X-A: 1\n# X-B: 2"
    );
    key_press(&mut h, egui::Key::Z, cmd_mod());
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "GET https://api.test\nX-A: 1\nX-B: 2"
    );
}

#[test]
fn http_raw_snippets_menu_and_syntax_reference_insert_and_undo() {
    let dir = workspace(&[(
        "api.http",
        "### Login\n# @name login\nPOST https://api.test/login\n\n",
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");
    click(&mut h, "Raw");

    // Place caret at the end of the file.
    let end_byte = h.state().workspace.buffer().unwrap().text().len();
    {
        let app = h.state_mut();
        let buf = app.workspace.buffer().unwrap();
        let end_char = reqdeck_core::code_editor::byte_to_char_index(buf.text(), end_byte);
        app.workspace.set_cursor_index(end_char);
        if let Some(ed) = app.code_editors.get_mut(Path::new("api.http")) {
            ed.selection = reqdeck_core::code_editor::Selection::collapsed(end_byte);
        }
    }
    h.run_steps(2);

    // The Insert menu lists common snippets; the reference adds one per `# @name` request.
    click(&mut h, "Insert");
    assert!(h.query_by_label("POST with JSON").is_some());
    assert!(h.query_by_label("Bearer token").is_some());
    popup_item(&mut h, "Syntax reference…");
    assert!(
        h.query_by_label("Insert {{login.response.body.…}}")
            .is_some(),
        "named request should appear in the syntax reference"
    );
    click(&mut h, "Insert {{login.response.body.…}}");

    let text = h.state().workspace.buffer().unwrap().text().to_owned();
    assert!(
        text.contains("{{login.response.body.id}}"),
        "expected chained response ref inserted, got:\n{text}"
    );
    let sel = h
        .state()
        .code_editors
        .get(Path::new("api.http"))
        .unwrap()
        .selection;
    assert!(
        !sel.is_empty(),
        "inserted snippet should select placeholder"
    );

    // Single Ctrl+Z undoes the snippet cleanly.
    key_press(&mut h, egui::Key::Z, cmd_mod());
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "### Login\n# @name login\nPOST https://api.test/login\n\n"
    );

    // Open Syntax reference popover, filter to Authorization, and insert it.
    click_in_menu(&mut h, "Insert", "Syntax reference…");
    h.state_mut().http_syntax_ref_filter = "Authorization".into();
    h.run_steps(2);
    assert!(h.query_by_label("Insert Authorization").is_some());
    assert!(h.query_by_label("Insert GET <url> [HTTP/1.1]").is_none());
    click(&mut h, "Insert Authorization");

    let auth_text = h.state().workspace.buffer().unwrap().text().to_owned();
    assert!(auth_text.contains("Authorization: Bearer {{token}}"));
    let auth_sel = h
        .state()
        .code_editors
        .get(Path::new("api.http"))
        .unwrap()
        .selection;
    assert_eq!(
        &auth_text[auth_sel.range()],
        "Bearer {{token}}",
        "placeholder selection must cover nested {{token}} braces completely"
    );
    key_press(&mut h, egui::Key::Z, cmd_mod());
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "### Login\n# @name login\nPOST https://api.test/login\n\n"
    );
}

#[test]
fn http_raw_completion_popup_vars_headers_and_files() {
    let dir = workspace(&[
        (
            "api.http",
            "@baseUrl = https://api.test\n### Login\n# @name login\nPOST {{baseUrl}}/login\n\n### Create\n",
        ),
        ("payload.json", "{\"ok\":true}\n"),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");
    click(&mut h, "Raw");

    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    key_press(&mut h, egui::Key::End, cmd_mod());

    // Type `POST {{` -> auto-closes to `POST {{}}` and opens variable/ref completions.
    h.event(egui::Event::Text("POST ".into()));
    h.run_steps(2);
    h.event(egui::Event::Text("{".into()));
    h.run_steps(1);
    h.event(egui::Event::Text("{".into()));
    h.run_steps(2);

    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .ends_with("POST {{}}")
    );
    assert!(
        h.state()
            .completion_popup
            .is_active_for(Path::new("api.http"))
    );

    // Filter to `baseUrl` and press Enter -> inserts `{{baseUrl}}` with caret after `}}`.
    h.event(egui::Event::Text("base".into()));
    h.run_steps(2);
    assert_eq!(h.state().completion_popup.items()[0].label, "baseUrl");
    key_press(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    assert!(
        !h.state()
            .completion_popup
            .is_active_for(Path::new("api.http"))
    );
    h.event(egui::Event::Text("/items".into()));
    h.run_steps(2);
    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .ends_with("POST {{baseUrl}}/items")
    );

    // Header value completion for `Content-Type: `.
    key_press(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    h.event(egui::Event::Text("Content-Type: ".into()));
    h.run_steps(2);
    assert!(
        h.state()
            .completion_popup
            .is_active_for(Path::new("api.http"))
    );
    assert_eq!(
        h.state().completion_popup.items()[0].label,
        "application/json"
    );
    key_press(&mut h, egui::Key::Tab, egui::Modifiers::NONE);
    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .ends_with("Content-Type: application/json")
    );

    // Body file include completion `< ` suggests `./payload.json`.
    key_press(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    key_press(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    h.event(egui::Event::Text("< ".into()));
    h.run_steps(2);
    assert!(
        h.state()
            .completion_popup
            .is_active_for(Path::new("api.http"))
    );
    assert!(
        h.state()
            .completion_popup
            .items()
            .iter()
            .any(|i| i.label == "./payload.json")
    );
    key_press(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .ends_with("< ./payload.json")
    );
}

#[test]
fn http_raw_hover_hints_on_method_and_header() {
    let dir = workspace(&[(
        "hints.http",
        "GET https://api.test/users\nAuthorization: Bearer tok\n",
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "hints.http");
    click(&mut h, "Raw");

    let input_rect = h.get_by_role(Role::MultilineTextInput).rect();

    // Hover `GET` on line 1.
    h.hover_at(egui::pos2(input_rect.min.x + 14.0, input_rect.min.y + 8.0));
    h.run_steps(4);
    assert!(
        h.query_by_label("Reads data without changing anything on the server.")
            .is_some(),
        "Raw .http editor should show method hint when hovering GET"
    );

    // Hover `Authorization` on line 2.
    h.hover_at(egui::pos2(input_rect.min.x + 30.0, input_rect.min.y + 30.0));
    h.run_steps(4);
    assert!(
        h.query_by_label("Authorization: Bearer {{token}}")
            .is_some(),
        "Raw .http editor should show header hint when hovering Authorization"
    );
}

#[test]
fn http_raw_diagnostics_pill_reports_syntax_errors_only_and_jumps() {
    let dir = workspace(&[(
        "diag.http",
        "### Broken\nGET\n\n### Valid\nGET https://{{undefinedVar}}/items\nX-Bad: {{unclosed\n",
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "diag.http");
    click(&mut h, "Raw");

    // Only syntax/structural errors (line 2 malformed request, line 6 unclosed `{{`),
    // never undefined variable warnings.
    assert!(
        h.query_by_label("2 errors").is_some(),
        "expected '2 errors' diagnostic pill"
    );

    // First click jumps to line 2, second click jumps to line 6.
    click(&mut h, "2 errors");
    let first_line = {
        let ed = h.state().code_editors.get(Path::new("diag.http")).unwrap();
        ed.line_index.byte_to_line(ed.selection.head) + 1
    };
    assert_eq!(first_line, 2);

    click(&mut h, "2 errors");
    let second_line = {
        let ed = h.state().code_editors.get(Path::new("diag.http")).unwrap();
        ed.line_index.byte_to_line(ed.selection.head) + 1
    };
    assert_eq!(second_line, 6);
}

#[test]
fn http_raw_auto_pairing_json_body_and_double_braces() {
    let dir = workspace(&[(
        "json.http",
        "POST https://api.test/items\nContent-Type: application/json\n\n",
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "json.http");
    click(&mut h, "Raw");

    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    key_press(&mut h, egui::Key::End, cmd_mod());

    // Inside JSON body: `{` auto-closes to `{}`, Enter splits with 2-space indent, `"` pairs.
    h.event(egui::Event::Text("{".into()));
    h.run_steps(2);
    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .ends_with("\n\n{}")
    );
    key_press(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    h.event(egui::Event::Text("\"".into()));
    h.run_steps(1);
    h.event(egui::Event::Text("k".into()));
    h.run_steps(1);
    h.event(egui::Event::Text("\"".into()));
    h.run_steps(1);
    h.event(egui::Event::Text(": ".into()));
    h.run_steps(1);
    h.event(egui::Event::Text("[".into()));
    h.run_steps(2);
    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .ends_with("{\n  \"k\": []\n}")
    );
    key_press(&mut h, egui::Key::Backspace, egui::Modifiers::NONE);
    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .ends_with("{\n  \"k\": \n}")
    );
}

const FOLDABLE_HTTP: &str = "\
POST https://api.test/users
Content-Type: application/json

{
  \"name\": \"Ada\",
  \"profile\": {
    \"role\": \"admin\",
    \"team\": \"core\"
  }
}
";

#[test]
fn raw_editor_gutter_chevron_badge_and_header_fold_controls() {
    let dir = workspace(&[
        ("fold.http", FOLDABLE_HTTP),
        (
            "flat.http",
            "POST https://api.test/ping\nContent-Type: application/json\n\n{\"ok\":true}\n",
        ),
    ]);
    let mut h = harness(dir.path());

    // Single-line JSON body has nothing to fold.
    click(&mut h, "flat.http");
    click(&mut h, "Raw");
    assert!(!menu_item_enabled(&mut h, EDITOR_MENU, "Fold all"));

    // Multi-line nested JSON body enables folding and shows gutter chevrons on lines 4 & 6.
    click(&mut h, "fold.http");
    assert!(menu_item_enabled(&mut h, EDITOR_MENU, "Fold all"));
    assert!(h.query_by_label("Fold line 4").is_some());
    assert!(h.query_by_label("Fold line 6").is_some());

    // "Fold all" collapses nested line 6 (leaving outer line 4 open).
    click_in_menu(&mut h, EDITOR_MENU, "Fold all");
    {
        let ed = h.state().code_editors.get(Path::new("fold.http")).unwrap();
        assert!(ed.collapsed_folds.contains(&5));
        assert!(!ed.collapsed_folds.contains(&3));
        assert!(ed.fold_map.is_line_hidden(6));
        assert!(ed.fold_map.is_line_hidden(7));
        assert!(!ed.fold_map.is_line_hidden(8)); // closing `}` stays visible
    }
    assert!(h.query_by_label("Unfold line 6").is_some());
    assert!(h.query_by_label("Unfold 2 lines").is_some());
    assert!(!h.state().workspace.buffer().unwrap().is_dirty());

    // Clicking the inline badge unfolds line 6.
    click(&mut h, "Unfold 2 lines");
    assert!(
        h.state()
            .code_editors
            .get(Path::new("fold.http"))
            .unwrap()
            .collapsed_folds
            .is_empty()
    );

    // Gutter chevron collapses outer line 4 and hides lines 5..=8, keeping closing line 10 visible.
    click(&mut h, "Fold line 4");
    {
        let ed = h.state().code_editors.get(Path::new("fold.http")).unwrap();
        assert!(ed.collapsed_folds.contains(&3));
        assert!(ed.fold_map.is_line_hidden(4));
        assert!(ed.fold_map.is_line_hidden(8));
        assert!(!ed.fold_map.is_line_hidden(9));
    }

    // "Unfold all" unfolds everything.
    click_in_menu(&mut h, EDITOR_MENU, "Unfold all");
    assert!(
        h.state()
            .code_editors
            .get(Path::new("fold.http"))
            .unwrap()
            .collapsed_folds
            .is_empty()
    );
}

#[test]
fn raw_editor_fold_shortcuts_navigation_edit_shift_and_auto_reveal() {
    let dir = workspace(&[("fold.http", FOLDABLE_HTTP)]);
    let mut h = harness(dir.path());
    click(&mut h, "fold.http");
    click(&mut h, "Raw");

    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);

    // Jump caret into nested `"role": "admin"` (line 7, 0-based line 6).
    let role_byte = FOLDABLE_HTTP.find("role").unwrap();
    {
        let app = h.state_mut();
        let buf = app.workspace.buffer().unwrap();
        app.code_editors
            .get_mut(Path::new("fold.http"))
            .unwrap()
            .jump_to(
                buf,
                role_byte,
                None,
                crate::code_editor::state::ScrollRequest::Minimal,
            );
    }
    h.run_steps(2);

    let cmd_shift = egui::Modifiers {
        shift: true,
        ..cmd_mod()
    };
    // First Ctrl+Shift+[ folds innermost nested object (line 6 -> 0-based 5) and clamps caret to line 5.
    key_press(&mut h, egui::Key::OpenBracket, cmd_shift);
    {
        let ed = h.state().code_editors.get(Path::new("fold.http")).unwrap();
        assert!(ed.collapsed_folds.contains(&5));
        assert_eq!(ed.line_index.byte_to_line(ed.selection.head), 5);
    }

    // Pressing ArrowDown from collapsed line 5 skips hidden lines 6..=7 and lands on closing line 8.
    key_press(&mut h, egui::Key::ArrowDown, egui::Modifiers::NONE);
    {
        let ed = h.state().code_editors.get(Path::new("fold.http")).unwrap();
        assert_eq!(ed.line_index.byte_to_line(ed.selection.head), 8);
    }

    // Typing Enter on line 0 above shifts the collapsed fold from 5 -> 6 without unfolding.
    key_press(&mut h, egui::Key::Home, cmd_mod());
    key_press(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    {
        let ed = h.state().code_editors.get(Path::new("fold.http")).unwrap();
        assert!(ed.collapsed_folds.contains(&6));
        assert!(!ed.collapsed_folds.contains(&5));
    }

    // Ctrl+Shift+] while caret is on line 0 does nothing; jumping into the hidden region auto-unfolds it.
    let hidden_byte = h
        .state()
        .workspace
        .buffer()
        .unwrap()
        .text()
        .find("team")
        .unwrap();
    {
        let app = h.state_mut();
        let buf = app.workspace.buffer().unwrap();
        app.code_editors
            .get_mut(Path::new("fold.http"))
            .unwrap()
            .jump_to(
                buf,
                hidden_byte,
                None,
                crate::code_editor::state::ScrollRequest::Minimal,
            );
    }
    h.run_steps(2);
    assert!(
        h.state()
            .code_editors
            .get(Path::new("fold.http"))
            .unwrap()
            .collapsed_folds
            .is_empty()
    );

    // Folding with word wrap enabled keeps layout valid and Ctrl+Shift+] unfolds at caret.
    click_in_menu(&mut h, EDITOR_MENU, "Wrap lines");
    h.state_mut()
        .code_editors
        .get_mut(Path::new("fold.http"))
        .unwrap()
        .request_focus = true;
    h.run_steps(2);
    key_press(&mut h, egui::Key::OpenBracket, cmd_shift);
    assert!(
        h.state()
            .code_editors
            .get(Path::new("fold.http"))
            .unwrap()
            .collapsed_folds
            .contains(&6)
    );
    key_press(&mut h, egui::Key::CloseBracket, cmd_shift);
    assert!(
        h.state()
            .code_editors
            .get(Path::new("fold.http"))
            .unwrap()
            .collapsed_folds
            .is_empty()
    );
}

#[test]
fn raw_editor_fold_shortcuts_accept_shifted_logical_keys_and_closing_line() {
    let dir = workspace(&[("fold.http", FOLDABLE_HTTP)]);
    let mut h = harness(dir.path());
    click(&mut h, "fold.http");
    click(&mut h, "Raw");
    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);

    let closing_byte = FOLDABLE_HTTP.rfind('}').unwrap();
    {
        let app = h.state_mut();
        let buf = app.workspace.buffer().unwrap();
        app.code_editors
            .get_mut(Path::new("fold.http"))
            .unwrap()
            .jump_to(
                buf,
                closing_byte,
                None,
                crate::code_editor::state::ScrollRequest::Minimal,
            );
    }
    h.run_steps(2);

    let cmd_shift = egui::Modifiers {
        shift: true,
        ..cmd_mod()
    };
    key_press(&mut h, egui::Key::OpenCurlyBracket, cmd_shift);
    assert!(
        h.state()
            .code_editors
            .get(Path::new("fold.http"))
            .unwrap()
            .collapsed_folds
            .contains(&3)
    );
    key_press(&mut h, egui::Key::CloseCurlyBracket, cmd_shift);
    assert!(
        h.state()
            .code_editors
            .get(Path::new("fold.http"))
            .unwrap()
            .collapsed_folds
            .is_empty()
    );
}

#[test]
fn raw_editor_keeps_folds_across_multiple_edits_in_one_frame() {
    let dir = workspace(&[("fold.http", FOLDABLE_HTTP)]);
    let mut h = harness(dir.path());
    click(&mut h, "fold.http");
    click(&mut h, "Raw");
    click(&mut h, "Fold line 4");

    {
        let ed = h
            .state_mut()
            .code_editors
            .get_mut(Path::new("fold.http"))
            .unwrap();
        ed.selection = reqdeck_core::code_editor::Selection::new(0, 0);
        ed.request_focus = true;
    }
    h.run_steps(2);

    for _ in 0..3 {
        // `Harness::event` runs one frame per event, so push raw input directly.
        h.input_mut().events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
    }
    h.run_steps(2);

    let ed = h.state().code_editors.get(Path::new("fold.http")).unwrap();
    assert_eq!(
        ed.collapsed_folds.iter().copied().collect::<Vec<_>>(),
        vec![6]
    );
    assert!(ed.fold_map.is_line_hidden(7));
}

#[test]
fn raw_editor_delete_across_fold_removes_hidden_bytes() {
    let dir = workspace(&[("fold.http", FOLDABLE_HTTP)]);
    let mut h = harness(dir.path());
    click(&mut h, "fold.http");
    click(&mut h, "Raw");

    // Collapse outer JSON object (line 4 -> 0-based 3).
    click(&mut h, "Fold line 4");
    assert!(
        h.state()
            .code_editors
            .get(Path::new("fold.http"))
            .unwrap()
            .fold_map
            .is_line_hidden(6)
    );

    // Select from start of line 3 (`{`) through end of closing line 9 (`}`), then Backspace.
    let start = FOLDABLE_HTTP.find('{').unwrap();
    let end = FOLDABLE_HTTP.rfind('}').unwrap() + 1;
    {
        let ed = h
            .state_mut()
            .code_editors
            .get_mut(Path::new("fold.http"))
            .unwrap();
        ed.selection = reqdeck_core::code_editor::Selection::new(start, end);
        ed.request_focus = true;
    }
    h.run_steps(2);
    key_press(&mut h, egui::Key::Backspace, egui::Modifiers::NONE);

    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "POST https://api.test/users\nContent-Type: application/json\n\n\n"
    );
    assert!(
        h.state()
            .code_editors
            .get(Path::new("fold.http"))
            .unwrap()
            .collapsed_folds
            .is_empty()
    );
}

#[test]
fn status_bar_counts_undefined_variables_and_jumps_between_them() {
    let dir = workspace(&[(
        "vars.http",
        "@known = 1\n### One\nGET https://api.test/{{known}}/{{first}}\n\n### Two\nGET https://api.test/{{second}}\n",
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "vars.http");
    click(&mut h, "Raw");

    let line = |h: &Harness<'_, ReqDeckApp>| {
        let editor = h.state().code_editors.get(Path::new("vars.http")).unwrap();
        editor.line_index.byte_to_line(editor.selection.head) + 1
    };
    let mut visited = Vec::new();
    for _ in 0..3 {
        click(&mut h, "2 undefined variables");
        visited.push(line(&h));
    }
    assert_eq!(visited, [3, 6, 3], "each click should visit the next one");
}

#[test]
fn raw_send_button_sends_the_request_at_the_cursor() {
    let server = TestServer::start(200, "text/plain", "second").unwrap();
    let source = format!(
        "### First\nGET http://127.0.0.1:1/never\n\n### Second\nGET {}/second\n",
        server.url
    );
    let dir = workspace(&[("multi.http", &source)]);
    let mut h = harness(dir.path());
    click(&mut h, "multi.http");
    click(&mut h, "Raw");

    let offset = source.find("/second").unwrap();
    {
        let app = h.state_mut();
        app.workspace.set_cursor_index(offset);
        let editor = app.code_editors.get_mut(Path::new("multi.http")).unwrap();
        editor.selection = reqdeck_core::code_editor::Selection::collapsed(offset);
    }
    h.run_steps(2);
    click(&mut h, "Send");
    wait_for_response(&mut h);
    assert_eq!(server.received().path, "/second");
}

#[test]
fn undefined_variable_count_ignores_other_error_spans() {
    let dir = workspace(&[(
        "vars.http",
        "### One\n# @name\nGET https://api.test/{{first}}/{{ first }}\nX-Ref: {{login.response.body.id}}\nX-Open: {{oops\n",
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "vars.http");
    click(&mut h, "Raw");
    assert!(h.query_by_label("1 undefined variable").is_some());
}

#[test]
fn problem_jump_visits_the_next_line_of_each_kind() {
    let dir = workspace(&[(
        "vars.http",
        "### One\nGET https://api.test/{{first}}\nX-A: {{\n\n### Two\nGET https://api.test/{{second}}\n",
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "vars.http");
    click(&mut h, "Raw");

    let line = |h: &Harness<'_, ReqDeckApp>| {
        let editor = h.state().code_editors.get(Path::new("vars.http")).unwrap();
        editor.line_index.byte_to_line(editor.selection.head) + 1
    };
    let mut visited = Vec::new();
    for label in ["2 undefined variables", "1 error", "2 undefined variables"] {
        click(&mut h, label);
        visited.push(line(&h));
    }
    assert_eq!(visited, [2, 3, 6]);
}

#[test]
fn insert_button_closes_the_open_reference() {
    let dir = workspace(&[("api.http", "GET https://api.test/\n")]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");
    click(&mut h, "Raw");
    click_in_menu(&mut h, "Insert", "Syntax reference…");
    assert!(h.query_by_label("Insert Authorization").is_some());
    click(&mut h, "Insert");
    assert!(h.query_by_label("Insert Authorization").is_none());
    assert!(h.query_by_label("Syntax reference…").is_none());
    click(&mut h, "Insert");
    assert!(h.query_by_label("Syntax reference…").is_some());
}

#[test]
fn raw_request_navigation_buttons_picker_and_shortcuts() {
    let server = TestServer::start(200, "text/plain", "ok").unwrap();
    let source = format!(
        "@host = {}\n\n\
         ### First\n\
         POST {{{{host}}}}/one\n\n\
         ### Second\n\
         # @name second_req\n\
         GET {{{{host}}}}/two\n\n\
         ### Third\n\
         DELETE {{{{host}}}}/three\n",
        server.url
    );
    let dir = workspace(&[("nav.http", &source)]);
    let mut h = harness(dir.path());
    click(&mut h, "nav.http");
    click(&mut h, "Raw");

    let caret_line = |h: &Harness<'_, ReqDeckApp>| {
        let editor = h.state().code_editors.get(Path::new("nav.http")).unwrap();
        editor.line_index.byte_to_line(editor.selection.head) + 1
    };
    let is_enabled = |h: &Harness<'_, ReqDeckApp>, label: &str| {
        !h.get_by_label(label).accesskit_node().is_disabled()
    };

    // Toolbar order: Send -> Previous -> Next -> Jump picker -> Insert -> More.
    let toolbar_labels = [
        "Send",
        "Previous request",
        "Next request",
        "Jump to request",
        "Insert",
        EDITOR_MENU,
    ];
    for pair in toolbar_labels.windows(2) {
        let left = h.get_by_label(pair[0]).rect();
        let right = h.get_by_label(pair[1]).rect();
        assert!(
            left.max.x <= right.min.x + 1.0,
            "{} ({left:?}) should appear left of {} ({right:?})",
            pair[0],
            pair[1]
        );
    }

    // Cursor starts in preamble (line 1): Previous is disabled, Next enters request #1.
    assert_eq!(caret_line(&h), 1);
    assert!(!is_enabled(&h, "Previous request"));
    assert!(is_enabled(&h, "Next request"));
    assert!(h.query_by_label("1/3").is_some());

    // Clicking Next from preamble lands on request #1's method line (line 4), not #2.
    click(&mut h, "Next request");
    assert_eq!(caret_line(&h), 4);
    assert!(!is_enabled(&h, "Previous request"));
    assert!(is_enabled(&h, "Next request"));
    assert!(h.query_by_label("1/3").is_some());

    // Clicking Next again moves to request #2 (line 8) and enables Previous.
    click(&mut h, "Next request");
    assert_eq!(caret_line(&h), 8);
    assert!(is_enabled(&h, "Previous request"));
    assert!(is_enabled(&h, "Next request"));
    assert!(h.query_by_label("2/3").is_some());

    // Editor stays focused after clicking Next, so Ctrl+Enter immediately sends request #2.
    key_press(&mut h, egui::Key::Enter, cmd_mod());
    wait_for_response(&mut h);
    assert_eq!(server.received().path, "/two");

    // Alt+Down jumps to request #3 (line 11) and disables Next at the last request.
    let alt = egui::Modifiers::ALT;
    key_press(&mut h, egui::Key::ArrowDown, alt);
    assert_eq!(caret_line(&h), 11);
    assert!(is_enabled(&h, "Previous request"));
    assert!(!is_enabled(&h, "Next request"));
    assert!(h.query_by_label("3/3").is_some());

    // Alt+Down at the last request does not wrap around or move the caret.
    key_press(&mut h, egui::Key::ArrowDown, alt);
    assert_eq!(caret_line(&h), 11);

    // Alt+Up steps back to request #2 (line 8).
    key_press(&mut h, egui::Key::ArrowUp, alt);
    assert_eq!(caret_line(&h), 8);
    assert!(h.query_by_label("2/3").is_some());

    // Opening the Jump picker lists all requests with method + name (+ #id) and jumps directly.
    click(&mut h, "Jump to request");
    assert!(h.query_by_label("GET Second (#second_req)").is_some());
    assert!(h.query_by_label("DELETE Third").is_some());
    popup_item(&mut h, "POST First");
    assert_eq!(caret_line(&h), 4);
    assert!(!is_enabled(&h, "Previous request"));
    assert!(is_enabled(&h, "Next request"));
    assert!(h.query_by_label("1/3").is_some());

    // Alt+Up at the first request does not wrap around or move into the separator line.
    key_press(&mut h, egui::Key::ArrowUp, alt);
    assert_eq!(caret_line(&h), 4);
}

#[test]
fn raw_request_navigation_hidden_for_single_request_and_empty_files() {
    let dir = workspace(&[
        ("single.http", "### Only\nGET https://api.test/only\n"),
        ("empty.http", "@host = https://api.test\n# preamble only\n"),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "single.http");
    click(&mut h, "Raw");

    assert!(h.query_by_label("Previous request").is_none());
    assert!(h.query_by_label("Next request").is_none());
    assert!(h.query_by_label("Jump to request").is_none());
    assert!(h.query_by_label("Only").is_some());

    click(&mut h, "empty.http");
    assert!(h.query_by_label("Previous request").is_none());
    assert!(h.query_by_label("Next request").is_none());
    assert!(h.query_by_label("Jump to request").is_none());
    assert!(h.query_by_label("No requests in this file").is_some());
}
