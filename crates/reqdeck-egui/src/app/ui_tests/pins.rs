use super::*;

#[test]
fn cross_file_pinning_unpinning_and_cards_jump_autosave_and_clear_filter() {
    let dir = workspace(&[
        (
            "auth/login.http",
            "### Health\nGET https://api.test/health\n\n### Login\nPOST https://api.test/login\n",
        ),
        (
            "users.http",
            "### List users\nGET https://api.test/users\n\n### Create user\nPOST https://api.test/users\n",
        ),
    ]);
    let mut h = harness(dir.path());

    // Empty pin list hides the Pinned sidebar section.
    assert!(h.query_by_label("Pinned (0)").is_none());

    // Open auth/login.http and pin the second request ("Login").
    click(&mut h, "login.http");
    let mut pin_buttons: Vec<_> = h.get_all_by_label("Pin").collect();
    pin_buttons.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    assert_eq!(pin_buttons.len(), 2);
    pin_buttons[1].click();
    h.run_steps(3);
    assert!(h.query_by_label("Pinned (1)").is_some());
    assert!(h.query_by_label("Pinned").is_some());

    // Apply a filter that hides "Login" in auth/login.http.
    editor_text_inputs(&h)[0].click();
    h.run_steps(2);
    h.event(egui::Event::Text("health".into()));
    h.run_steps(3);
    assert!(h.query_by_label("1 of 2").is_some());

    // Switch to users.http, pin "Create user", and make a dirty edit to "List users".
    click(&mut h, "users.http");
    let mut pin_buttons: Vec<_> = h.get_all_by_label("Pin").collect();
    pin_buttons.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    pin_buttons[1].click();
    h.run_steps(3);
    assert!(h.query_by_label("Pinned (2)").is_some());

    click(&mut h, "List users");
    click(&mut h, "Add header");
    h.event(egui::Event::Text("X-Edited".into()));
    h.run_steps(3);
    let mut inputs: Vec<_> = h.get_all_by_role(Role::TextInput).collect();
    inputs.sort_by(|a, b| {
        a.rect()
            .min
            .y
            .total_cmp(&b.rect().min.y)
            .then_with(|| a.rect().min.x.total_cmp(&b.rect().min.x))
    });
    inputs.last().unwrap().click();
    h.run_steps(2);
    h.event(egui::Event::Text("true".into()));
    h.run_steps(3);
    assert!(h.state().workspace.buffer().unwrap().is_dirty());

    // Click "Login" in the Pinned sidebar: autosaves users.http, switches to auth/login.http,
    // clears the hiding filter, and expands & activates card 1.
    click_leftmost(&mut h, "Login");
    assert_eq!(
        h.state().workspace.buffer().unwrap().path(),
        Path::new("auth/login.http")
    );
    assert!(
        fs::read_to_string(dir.path().join("users.http"))
            .unwrap()
            .contains("X-Edited: true")
    );
    let login_state = h
        .state()
        .cards
        .file_state(Path::new("auth/login.http"))
        .unwrap();
    assert!(login_state.filter.is_empty());
    assert_eq!(login_state.active_block_index(), Some(1));
    assert!(login_state.is_block_expanded(1));

    // Unpin both items using the sidebar × buttons; section disappears when empty.
    click(&mut h, "Unpin Login");
    assert!(h.query_by_label("Pinned (1)").is_some());
    click(&mut h, "Unpin Create user");
    assert!(h.state().state.pins().is_empty());
    assert!(h.query_by_label("Pinned (1)").is_none());
}

#[test]
fn jumping_to_pin_in_raw_view_stays_raw_moves_cursor_and_sends_pinned_request() {
    let first_server = TestServer::start(200, "text/plain", "first").unwrap();
    let second_server = TestServer::start(200, "text/plain", "second").unwrap();
    let users = format!(
        "### First\nGET {}/first\n\n### Target\nPOST {}/target\nContent-Type: text/plain\n\nhi\n",
        first_server.url, second_server.url
    );
    let dir = workspace(&[
        ("other.http", "### Other\nGET https://api.test/other\n"),
        ("users.http", &users),
    ]);
    let mut h = harness(dir.path());

    // Pin "Target" (block 1) in users.http.
    click(&mut h, "users.http");
    let mut pin_buttons: Vec<_> = h.get_all_by_label("Pin").collect();
    pin_buttons.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    pin_buttons[1].click();
    h.run_steps(3);

    // Switch to Raw view and open other.http.
    click(&mut h, "Raw");
    assert_eq!(h.state().prefs.editor_mode, EditorViewMode::Raw);
    click(&mut h, "other.http");
    assert_eq!(
        h.state().workspace.buffer().unwrap().path(),
        Path::new("other.http")
    );

    // Click the "Target" pin in the sidebar: must STAY in Raw view and move cursor to block 1.
    click_leftmost(&mut h, "Target");
    assert_eq!(h.state().prefs.editor_mode, EditorViewMode::Raw);
    assert_eq!(
        h.state().workspace.buffer().unwrap().path(),
        Path::new("users.http")
    );
    let cursor_line = parser::cursor_line(
        h.state().workspace.buffer().unwrap().text(),
        h.state().workspace.cursor_index(),
    );
    assert_eq!(cursor_line, 3, "cursor should land on ### Target line");

    // Ctrl+Enter immediately sends the pinned request ("Target").
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    wait_for_response(&mut h);
    let received = second_server.received();
    assert_eq!(received.method, "POST");
    assert_eq!(received.path, "/target");
    assert_eq!(received.body, "hi");
    drop(first_server);
}

#[test]
fn persists_last_workspace_and_pins_across_restarts_with_cli_override_and_missing_fallback() {
    let state_dir = tempfile::tempdir().unwrap();
    let state_path = state_dir.path().join("state.json");
    let ws_a = workspace(&[("users.http", "### Get users\nGET https://api.test/users\n")]);
    let ws_b = workspace(&[(
        "orders.http",
        "### Get orders\nGET https://api.test/orders\n",
    )]);

    // Session 1: open ws_a and pin "Get users".
    {
        let mut h = harness_with_state(Some(ws_a.path()), Some(&state_path));
        click(&mut h, "users.http");
        click(&mut h, "Pin");
        assert!(h.query_by_label("Pinned (1)").is_some());
    }

    // Session 2: launch with NO CLI arg -> restores ws_a and its pin.
    {
        let h = harness_with_state(None, Some(&state_path));
        assert_eq!(
            h.state().workspace.root(),
            Some(ws_a.path().canonicalize().unwrap().as_path())
        );
        assert_eq!(h.state().status, "Restored last workspace");
        assert_eq!(h.state().state.pins().len(), 1);
        assert_eq!(h.state().state.pins()[0].name, "Get users");
        assert!(h.query_by_label("Pinned (1)").is_some());
    }

    // Session 3: explicit CLI arg overrides last_workspace and updates state.json.
    let ws_b_path = ws_b.path().canonicalize().unwrap();
    {
        let h = harness_with_state(Some(ws_b.path()), Some(&state_path));
        assert_eq!(h.state().workspace.root(), Some(ws_b_path.as_path()));
        assert!(h.state().state.pins().is_empty());
    }

    // Drop ws_b so the saved last_workspace no longer exists on disk.
    drop(ws_b);

    // Session 4: launch with NO CLI arg -> graceful fallback to empty start screen.
    {
        let h = harness_with_state(None, Some(&state_path));
        assert!(h.state().workspace.root().is_none());
        assert!(h.state().error.is_none());
        assert_eq!(h.state().status, "Open a workspace to get started");
    }
}

#[test]
fn file_and_folder_mutations_update_and_remove_pins() {
    let dir = workspace(&[
        (
            "auth/login.http",
            "### Login\nPOST https://api.test/login\n",
        ),
        ("users.http", "### Users\nGET https://api.test/users\n"),
    ]);
    let mut h = harness(dir.path());

    click(&mut h, "login.http");
    click(&mut h, "Pin");
    click(&mut h, "users.http");
    click(&mut h, "Pin");
    assert_eq!(h.state().state.pins().len(), 2);

    // Rename folder auth -> security.
    context_menu(&mut h, "auth", "Rename…");
    h.event(egui::Event::Text("security".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert_eq!(
        h.state().state.pins()[0].path,
        Path::new("security/login.http")
    );

    // Rename users.http -> people.http.
    context_menu(&mut h, "users.http", "Rename…");
    h.event(egui::Event::Text("people.http".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert_eq!(h.state().state.pins()[1].path, Path::new("people.http"));

    // Delete people.http -> its pin is removed.
    context_menu(&mut h, "people.http", "Delete…");
    click(&mut h, "Delete permanently");
    assert_eq!(h.state().state.pins().len(), 1);
    assert_eq!(
        h.state().state.pins()[0].path,
        Path::new("security/login.http")
    );
}

#[test]
fn failed_autosave_blocks_jumping_to_pinned_request_in_another_file() {
    let dir = workspace(&[
        ("a.http", "### A\nGET https://api.test/a\n"),
        ("b.http", "### B\nGET https://api.test/b\n"),
    ]);
    let mut h = harness(dir.path());

    // Pin B, then open A and edit its URL field (auto-focused on open).
    click(&mut h, "b.http");
    click(&mut h, "Pin");
    click(&mut h, "a.http");
    h.event(egui::Event::Text("/local".into()));
    h.run_steps(3);
    assert!(h.state().workspace.buffer().unwrap().is_dirty());

    // Externally modify a.http so autosave fails.
    fs::write(dir.path().join("a.http"), "external edit\n").unwrap();

    // Clicking pin B must abort the jump and keep a.http intact.
    click_leftmost(&mut h, "B");
    assert_eq!(
        h.state().workspace.buffer().unwrap().path(),
        Path::new("a.http")
    );
    assert!(h.state().workspace.buffer().unwrap().is_dirty());
    assert!(
        h.state()
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("changed outside")
    );
}

#[test]
fn pinned_method_badges_and_titles_align_across_get_delete_and_patch() {
    let dir = workspace(&[(
        "todos.http",
        concat!(
            "### Get todo\nGET https://api.test/todos/1\n\n",
            "### Delete todo\nDELETE https://api.test/todos/1\n\n",
            "### Patch todo\nPATCH https://api.test/todos/1\n",
        ),
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "todos.http");

    // Pin all three requests (GET, DELETE, PATCH).
    for _ in 0..3 {
        let mut pin_buttons: Vec<_> = h.get_all_by_label("Pin").collect();
        pin_buttons.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
        pin_buttons[0].click();
        h.run_steps(3);
    }
    assert!(h.query_by_label("Pinned (3)").is_some());

    let leftmost_rect = |h: &Harness<'_, ReqDeckApp>, label: &str| {
        h.get_all_by_label(label)
            .map(|n| n.rect())
            .min_by(|a, b| a.min.x.total_cmp(&b.min.x))
            .unwrap_or_else(|| panic!("missing {label}"))
    };

    let get_badge = leftmost_rect(&h, "GET");
    let del_badge = leftmost_rect(&h, "DELETE");
    let pat_badge = leftmost_rect(&h, "PATCH");
    assert!(
        (get_badge.width() - del_badge.width()).abs() <= 1.0
            && (get_badge.width() - pat_badge.width()).abs() <= 1.0,
        "pinned method badges should share a fixed width: GET={get_badge:?}, DELETE={del_badge:?}, PATCH={pat_badge:?}"
    );
    assert!(
        (get_badge.max.x - del_badge.max.x).abs() <= 1.0
            && (get_badge.max.x - pat_badge.max.x).abs() <= 1.0,
        "pinned method badges should share the same right edge so titles align cleanly"
    );
}

#[test]
fn pin_jump_miss_cleans_up_pending_jump_and_workspace_switch_clears_highlight_cache() {
    let dir1 = workspace(&[
        ("a.http", "### A\nGET https://api.test/a\n"),
        ("b.http", "### B\nGET https://api.test/b\n"),
    ]);
    let dir2 = workspace(&[("c.http", "### C\nGET https://api.test/c\n")]);
    let mut h = harness(dir1.path());

    // Open a.http in Raw mode so `self.code_editors` caches galleys for dir1.
    click(&mut h, "a.http");
    click(&mut h, "Raw");
    assert!(
        h.state()
            .code_editors
            .values()
            .any(|state| state.cache.cached_line_count() > 0),
        "Raw view should populate per-line galley cache"
    );

    // Switch back to Cards, pin B, then externally remove B's request block from b.http.
    click(&mut h, "Cards");
    click(&mut h, "b.http");
    click(&mut h, "Pin");
    click(&mut h, "a.http");
    fs::write(dir1.path().join("b.http"), "# empty now\n").unwrap();

    // Seed a stale pending_raw_jump before triggering the failing pin jump.
    h.state_mut().pending_raw_jump = Some(super::super::RawJump {
        path: PathBuf::from("a.http"),
        char_index: 0,
    });
    click_leftmost(&mut h, "B");
    assert!(
        h.state()
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("no longer exists")
    );
    assert!(
        h.state().pending_raw_jump.is_none(),
        "Pin jump miss must clear stale pending_raw_jump"
    );

    // Switching workspaces must clear CodeEditorState caches so dir1's galleys are not retained.
    h.state_mut().open_workspace(dir2.path()).unwrap();
    assert!(
        h.state().code_editors.is_empty(),
        "Switching workspaces must clear retained code editor caches"
    );
}

#[test]
fn pinned_and_file_rows_share_the_same_compact_spacing() {
    let dir = workspace(&[
        (
            "a.http",
            "### First\nGET https://api.test/1\n\n### Second\nGET https://api.test/2\n",
        ),
        ("b.http", "GET https://api.test/3\n"),
        ("c.http", "GET https://api.test/4\n"),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "a.http");
    for _ in 0..2 {
        h.get_all_by_label("Pin").next().unwrap().click();
        h.run_steps(3);
    }
    assert!(h.query_by_label("Pinned (2)").is_some());

    // The sidebar row is the tallest widget with this label on the left side.
    let row = |label: &str| {
        h.get_all_by_label(label)
            .map(|node| node.rect())
            .filter(|rect| rect.max.x < 300.0)
            .max_by(|a, b| a.height().total_cmp(&b.height()))
            .unwrap()
    };
    for (upper, lower) in [("First", "Second"), ("b.http", "c.http")] {
        let (upper, lower) = (row(upper), row(lower));
        assert!(
            (upper.height() - 26.0).abs() < 0.5 && (lower.min.y - upper.max.y - 2.0).abs() < 0.5,
            "rows should be 26px tall and 2px apart: {upper:?}, {lower:?}"
        );
    }
}

#[test]
fn unpin_button_stays_at_the_row_right_edge_while_hovered() {
    let dir = workspace(&[(
        "a.http",
        "### A long request name that never fits in the sidebar\nGET https://api.test/1\n",
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "a.http");
    click(&mut h, "Pin");

    for sidebar_width in [248.0, 170.0] {
        if sidebar_width < 248.0 {
            // Drag the sidebar edge, as a user would.
            let (from, to) = (egui::pos2(248.0, 400.0), egui::pos2(sidebar_width, 400.0));
            for (pos, pressed) in [(from, true), (to, false)] {
                h.hover_at(pos);
                h.run_steps(2);
                h.event(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
                h.run_steps(2);
            }
        }
        h.run_steps(3);
        let row = |h: &Harness<'_, ReqDeckApp>| {
            h.get_all_by_label("A long request name that never fits in the sidebar")
                .map(|node| node.rect())
                .filter(|rect| rect.max.x < 300.0)
                .max_by(|a, b| a.width().total_cmp(&b.width()))
                .unwrap()
        };
        let before = row(&h);
        assert!(before.max.x <= sidebar_width, "{before:?}");
        h.hover_at(before.center());
        h.run_steps(3);
        let after = row(&h);
        let button = h
            .get_by_label("Unpin A long request name that never fits in the sidebar")
            .rect();
        assert!(
            (after.max.x - before.max.x).abs() < 0.5
                && (after.max.x - button.max.x - 3.0).abs() < 0.5
                && (after.center().y - button.center().y).abs() < 0.5,
            "sidebar {sidebar_width}: before={before:?}, after={after:?}, button={button:?}"
        );
    }
}
