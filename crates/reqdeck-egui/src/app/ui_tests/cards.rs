use super::*;

#[test]
fn card_view_defaults_for_empty_single_multi_and_env_files() {
    let dir = workspace(&[
        ("empty.http", ""),
        (
            "single.http",
            "### Only one\nGET https://example.test/one\n",
        ),
        (
            "multi.http",
            "# Header\n@id = 1\n\n### List users\nGET https://example.test/users\n\n### Create user\nPOST https://example.test/users\nContent-Type: application/json\n\n{}\n",
        ),
        ("env/dev.env", "baseUrl=https://example.test\n"),
    ]);
    let mut h = harness(dir.path());

    // Empty .http file falls back to an immediately editable raw editor.
    click(&mut h, "empty.http");
    assert_eq!(h.get_all_by_role(Role::MultilineTextInput).count(), 1);
    assert!(h.state().cards.is_raw_fallback(Path::new("empty.http")));

    // Single-request GET .http file opens expanded with structured URL, Headers, and `+ Body`.
    click(&mut h, "single.http");
    assert!(h.query_by_label("HEADERS").is_some());
    assert!(h.query_by_label("+ Header").is_some());
    assert!(h.query_by_label("+ Body").is_some());
    assert_eq!(h.query_all_by_role(Role::MultilineTextInput).count(), 0);
    let single_state = h
        .state()
        .cards
        .file_state(Path::new("single.http"))
        .expect("single.http card state");
    assert!(single_state.is_block_expanded(0));
    assert_eq!(single_state.active_block_index(), Some(0));

    // Multi-request .http file opens collapsed showing all names and method pills.
    click(&mut h, "multi.http");
    assert_eq!(h.query_all_by_role(Role::MultilineTextInput).count(), 0);
    assert!(h.query_by_label("HEADERS").is_none());
    assert!(h.query_by_label("File variables").is_some());
    assert!(h.query_by_label("List users").is_some());
    assert!(h.query_by_label("Create user").is_some());
    assert!(h.query_by_label("GET").is_some());
    assert!(h.query_by_label("POST").is_some());
    assert!(h.query_by_label("2 requests").is_some());

    // Non-.http files stay in Raw view without the Cards/Raw toggle.
    click(&mut h, "dev.env");
    assert_eq!(h.query_all_by_role(Role::MultilineTextInput).count(), 1);
    assert!(h.query_by_label("Cards").is_none());
}

#[test]
fn card_expand_collapse_send_while_collapsed_and_ctrl_enter() {
    let first_server = TestServer::start(200, "text/plain", "first-ok").unwrap();
    let second_server = TestServer::start(200, "text/plain", "second-ok").unwrap();
    let multi = format!(
        "### First call\nGET {}/first\n\n### Second call\nPOST {}/second\nContent-Type: text/plain\n\npayload\n",
        first_server.url, second_server.url
    );
    let dir = workspace(&[("multi.http", &multi)]);
    let mut h = harness(dir.path());
    click(&mut h, "multi.http");

    // Both cards start collapsed; no card sections or multiline editors are rendered.
    assert_eq!(h.query_all_by_role(Role::MultilineTextInput).count(), 0);
    assert!(h.query_by_label("HEADERS").is_none());

    // Click the second card's inline Send button while it is STILL collapsed.
    let mut send_buttons: Vec<_> = h.get_all_by_label("Send").collect();
    send_buttons.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    assert_eq!(send_buttons.len(), 2, "2 card Send buttons");
    send_buttons[1].click();
    h.run_steps(2);
    wait_for_response(&mut h);

    let received = second_server.received();
    assert_eq!(received.method, "POST");
    assert_eq!(received.path, "/second");
    assert_eq!(received.body, "payload");
    assert_eq!(
        h.state().cards.active_block(Path::new("multi.http")),
        Some(1)
    );
    // Card remains collapsed after clicking its Send button.
    assert!(h.query_by_label("HEADERS").is_none());

    // Click first card header to expand it and make it active, then send via Ctrl+Enter.
    click(&mut h, "First call");
    assert_eq!(h.query_all_by_label("HEADERS").count(), 1);
    assert_eq!(
        h.state().cards.active_block(Path::new("multi.http")),
        Some(0)
    );
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    wait_for_response(&mut h);
    let received = first_server.received();
    assert_eq!(received.method, "GET");
    assert_eq!(received.path, "/first");

    // Click Expand all -> both cards expanded (POST card also renders its Body multiline editor).
    click(&mut h, "Expand all");
    assert_eq!(h.query_all_by_label("HEADERS").count(), 2);
    assert_eq!(h.query_all_by_role(Role::MultilineTextInput).count(), 1);

    // Click Collapse all -> both cards collapsed.
    click(&mut h, "Collapse all");
    assert_eq!(h.query_all_by_label("HEADERS").count(), 0);
    assert_eq!(h.query_all_by_role(Role::MultilineTextInput).count(), 0);
}

#[test]
fn card_body_and_preamble_edits_autosave_losslessly_and_update_variables() {
    let server = TestServer::start(200, "text/plain", "ok").unwrap();
    let initial = format!(
        "@slug = v1\n\n### First\nGET {}/items/{{{{slug}}}}\n\n### Second\nGET {}/other\n",
        server.url, server.url
    );
    let dir = workspace(&[("api.http", &initial), ("other.http", "GET /ping\n")]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");

    // Expand the preamble card and append an override `@slug = v2` (later duplicate wins).
    click(&mut h, "File variables");
    assert_eq!(h.get_all_by_role(Role::MultilineTextInput).count(), 1);
    type_into_focused_editor(&mut h, "\n@slug = v2");
    assert!(h.state().workspace.buffer().unwrap().is_dirty());

    // Collapse preamble, expand Second card, and add a custom header via the Headers column view.
    click(&mut h, "File variables");
    click(&mut h, "Second");
    click(&mut h, "+ Header");
    // `+ Header` focuses the new row's Name field immediately; typing commits without losing focus.
    h.event(egui::Event::Text("X-Added".into()));
    h.run_steps(3);
    // Click the header Value field (rightmost TextInput in the card's header row) and type value.
    let mut inputs: Vec<_> = h.get_all_by_role(Role::TextInput).collect();
    inputs.sort_by(|a, b| {
        a.rect()
            .min
            .y
            .total_cmp(&b.rect().min.y)
            .then_with(|| a.rect().min.x.total_cmp(&b.rect().min.x))
    });
    // Row order: filter, URL, header Name, header Value.
    inputs.last().unwrap().click();
    h.run_steps(2);
    h.event(egui::Event::Text("yes".into()));
    h.run_steps(3);

    // Send First card while collapsed — it must resolve the updated `@slug = v2`!
    let mut send_buttons: Vec<_> = h.get_all_by_label("Send").collect();
    send_buttons.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    send_buttons[0].click();
    h.run_steps(2);
    wait_for_response(&mut h);

    let received = server.received();
    assert_eq!(received.method, "GET");
    assert_eq!(received.path, "/items/v2");

    // Switch files and verify exact autosaved contents without corrupting any block boundaries.
    click(&mut h, "other.http");
    let saved = fs::read_to_string(dir.path().join("api.http")).unwrap();
    let doc = parser::parse_document(&saved);
    assert_eq!(doc.blocks.len(), 2);
    assert_eq!(doc.blocks[0].name, "First");
    assert_eq!(doc.blocks[1].name, "Second");
    assert!(saved.contains("@slug = v2\n"));
    let second_req = doc.blocks[1].request.as_ref().unwrap();
    assert_eq!(
        second_req.headers,
        vec![("X-Added".to_owned(), "yes".to_owned())]
    );

    // Returning to api.http remembers which cards were expanded in memory.
    click(&mut h, "api.http");
    let state = h.state().cards.file_state(Path::new("api.http")).unwrap();
    assert!(state.is_block_expanded(1));
    assert!(!state.is_block_expanded(0));
}

#[test]
fn card_filter_append_request_and_cards_raw_view_switching() {
    let source =
        "### Get users\nGET {{baseUrl}}/users\n\n### Delete order\nDELETE {{baseUrl}}/orders/1\n";
    let dir = workspace(&[("api.http", source)]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");

    // Filter by method ("delete") hides "Get users" and shows "1 / 2 shown".
    editor_text_inputs(&h)[0].click();
    h.run_steps(2);
    h.event(egui::Event::Text("delete".into()));
    h.run_steps(3);
    assert!(h.query_by_label("Get users").is_none());
    assert!(h.query_by_label("Delete order").is_some());
    assert!(h.query_by_label("1 / 2 shown").is_some());

    // Clear filter via × restores both cards.
    click(&mut h, "×");
    assert!(h.query_by_label("Get users").is_some());
    assert!(h.query_by_label("Delete order").is_some());
    assert!(h.query_by_label("2 requests").is_some());

    // Click `+ Request` to append a 3rd block, automatically expanded with URL field focused.
    click(&mut h, "+ Request");
    assert!(h.query_by_label("New request").is_some());
    assert!(h.query_by_label("3 requests").is_some());
    assert_eq!(h.query_all_by_label("HEADERS").count(), 1);
    let expected_after_append = h.state().workspace.buffer().unwrap().text().to_owned();
    assert!(expected_after_append.contains("### New request\nGET {{baseUrl}}/\n"));

    // Switch to Raw mode: full buffer is shown unchanged in one MultilineTextInput.
    click(&mut h, "Raw");
    assert_eq!(h.state().prefs.editor_mode, EditorViewMode::Raw);
    assert_eq!(h.get_all_by_role(Role::MultilineTextInput).count(), 1);
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        expected_after_append
    );

    // Switch back to Cards mode: buffer is untouched and 3 cards are shown.
    click(&mut h, "Cards");
    assert_eq!(h.state().prefs.editor_mode, EditorViewMode::Cards);
    assert!(h.query_by_label("3 requests").is_some());
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        expected_after_append
    );
}

#[test]
fn invalid_card_shows_err_badge_and_rename_preserves_card_state() {
    let source = "### Broken\nGET\n\n### Healthy\nGET https://example.test/ok\n";
    let dir = workspace(&[("api.http", source)]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");

    assert!(h.query_by_label("ERR").is_some());
    assert!(h.query_by_label("GET").is_some());

    // Expand the second card, then rename the active file via its explorer context menu.
    click(&mut h, "Healthy");
    assert!(
        h.state()
            .cards
            .file_state(Path::new("api.http"))
            .unwrap()
            .is_block_expanded(1)
    );

    context_menu(&mut h, "api.http", "Rename…");
    h.event(egui::Event::Text("renamed.http".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);

    assert!(h.state().file_dialog().is_none());
    assert!(h.state().cards.file_state(Path::new("api.http")).is_none());
    let renamed_state = h
        .state()
        .cards
        .file_state(Path::new("renamed.http"))
        .expect("renamed.http should inherit card state");
    assert!(renamed_state.is_block_expanded(1));
}

#[test]
fn card_title_inline_rename_via_double_click_context_menu_escape_and_pin_sync() {
    let dir = workspace(&[
        (
            "graphql.http",
            "### Get user\nPOST https://api.test/graphql\n\n### List users\nPOST https://api.test/graphql\n",
        ),
        ("bare.http", "GET https://api.test/health\n"),
    ]);
    let root = dir.path().to_path_buf();
    let mut h = Harness::builder()
        .with_size([1000.0, 700.0])
        .with_step_dt(1.0 / 60.0)
        .with_max_steps(60)
        .build_eframe(move |cc| {
            let mut app = ReqDeckApp::new(Some(root));
            app.init_context(&cc.egui_ctx);
            app
        });
    h.run_steps(3);
    click(&mut h, "graphql.http");

    // Pin the second card (shares method+URL with card 0).
    let mut pin_buttons: Vec<_> = h.get_all_by_label("Pin").collect();
    pin_buttons.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    pin_buttons[1].click();
    h.run_steps(3);
    assert_eq!(h.state().state.pins()[0].name, "List users");

    // Rename card 1 via right-click context menu on the card title, then Escape to cancel.
    let mut card_titles: Vec<_> = h.get_all_by_label("List users").collect();
    card_titles.sort_by(|a, b| a.rect().min.x.total_cmp(&b.rect().min.x));
    // Rightmost "List users" is the card header (leftmost is the sidebar pin).
    card_titles.last().unwrap().click_secondary();
    h.run_steps(3);
    click(&mut h, "Rename");
    h.event(egui::Event::Text("Should cancel".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(
        !h.state().workspace.buffer().unwrap().is_dirty(),
        "canceling inline rename with Escape must not dirty the buffer"
    );
    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .contains("### List users\n")
    );

    // Rename card 1 again via context menu and commit with Enter.
    let mut card_titles: Vec<_> = h.get_all_by_label("List users").collect();
    card_titles.sort_by(|a, b| a.rect().min.x.total_cmp(&b.rect().min.x));
    card_titles.last().unwrap().click_secondary();
    h.run_steps(3);
    click(&mut h, "Rename");
    h.event(egui::Event::Text("All users".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);

    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "### Get user\nPOST https://api.test/graphql\n\n### All users\nPOST https://api.test/graphql\n"
    );
    assert_eq!(
        h.state().state.pins()[0].name,
        "All users",
        "pinned request name should sync immediately on inline rename"
    );
    // Card remains collapsed after context-menu rename.
    assert_eq!(h.query_all_by_role(Role::MultilineTextInput).count(), 0);

    // Switch to bare.http: graphql.http autosaves with the renamed heading.
    click(&mut h, "bare.http");
    assert_eq!(
        fs::read_to_string(dir.path().join("graphql.http")).unwrap(),
        "### Get user\nPOST https://api.test/graphql\n\n### All users\nPOST https://api.test/graphql\n"
    );

    // bare.http starts without `###` (rendered as "Unnamed request") and opens expanded.
    assert!(h.query_by_label("Unnamed request").is_some());
    assert!(h.query_by_label("HEADERS").is_some());

    // Double-click "Unnamed request" to enter inline rename, type a title, and switch to Raw
    // view to verify mid-rename commit and `### ` insertion.
    h.get_by_label("Unnamed request").click();
    h.run_steps(1);
    h.get_by_label("Unnamed request").click();
    h.run_steps(3);
    assert_eq!(
        editor_text_inputs(&h).len(),
        3,
        "double-clicking title should open inline rename TextEdit (filter + rename + card URL)"
    );
    // Card stays expanded after double-click.
    assert!(h.query_by_label("HEADERS").is_some());
    h.event(egui::Event::Text("Health check".into()));
    h.run_steps(2);
    click(&mut h, "Raw");
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "### Health check\nGET https://api.test/health\n"
    );

    // Switch back to Cards and verify the new title label renders cleanly.
    click(&mut h, "Cards");
    assert!(h.query_by_label("Health check").is_some());
    assert!(h.query_by_label("Unnamed request").is_none());
}

#[test]
fn card_structured_method_url_headers_and_body_editing_roundtrip_and_send() {
    let server = TestServer::start(200, "application/json", r#"{"saved":true}"#).unwrap();
    let initial = format!(
        "@tok = secret-42\n\n### Update item\nGET {}/items\nAccept: text/plain\nX-Remove: bye\n",
        server.url
    );
    let dir = workspace(&[("items.http", &initial)]);
    let mut h = harness(dir.path());
    click(&mut h, "items.http");

    // Single-request GET opens expanded with structured URL, Headers column view (NAME/VALUE),
    // and compact `+ Body` button (no body field yet), without duplicating the method pill in the header.
    assert!(h.query_by_label("GET").is_none());
    let name_hdr_rect = h.get_by_label("NAME").rect();
    let value_hdr_rect = h.get_by_label("VALUE").rect();
    assert!(h.query_by_label("+ Body").is_some());
    assert_eq!(h.query_all_by_role(Role::MultilineTextInput).count(), 0);

    // Verify NAME and VALUE column headers align directly above the header Name and Value inputs.
    let initial_inputs = editor_text_inputs(&h);
    let accept_rect = initial_inputs[2].rect();
    let accept_val_rect = initial_inputs[3].rect();
    assert!(
        (name_hdr_rect.min.x - accept_rect.min.x).abs() <= 1.0,
        "NAME header should align with name column: hdr={name_hdr_rect:?}, cell={accept_rect:?}"
    );
    assert!(
        (value_hdr_rect.min.x - accept_val_rect.min.x).abs() <= 1.0,
        "VALUE header should align with value column: hdr={value_hdr_rect:?}, cell={accept_val_rect:?}"
    );

    // Change HTTP method from GET -> POST using the card's method ComboBox.
    // Toolbar Env ComboBox is at top; card method ComboBox is below it.
    let mut combos: Vec<_> = h.get_all_by_role(Role::ComboBox).collect();
    combos.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    combos.last().unwrap().click();
    h.run_steps(3);
    click(&mut h, "POST");
    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .contains(&format!("POST {}/items\n", server.url))
    );
    // Switching to POST automatically reveals the Request Body field.
    assert_eq!(h.query_all_by_role(Role::MultilineTextInput).count(), 1);
    assert!(h.query_by_label("+ Body").is_none());

    // Edit the dedicated URL field (append `/42`).
    let inputs = editor_text_inputs(&h);
    // Order: [0] filter, [1] URL, [2] Accept, [3] text/plain, [4] X-Remove, [5] bye.
    assert_eq!(inputs.len(), 6);
    inputs[1].click();
    h.run_steps(2);
    h.key_press(egui::Key::End);
    h.event(egui::Event::Text("/42".into()));
    h.run_steps(3);
    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .contains(&format!("POST {}/items/42\n", server.url))
    );

    // Remove the second header (`X-Remove`) via its row `×` button (lowest `×`).
    let mut remove_buttons: Vec<_> = h.get_all_by_label("×").collect();
    remove_buttons.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    remove_buttons.last().unwrap().click();
    h.run_steps(3);
    assert!(
        !h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .contains("X-Remove")
    );

    // Add a new header `Authorization: Bearer {{tok}}` via `+ Header` (tests typing a space
    // in the header value and keeping focus across the first keystroke in Name).
    click(&mut h, "+ Header");
    h.event(egui::Event::Text("Authorization".into()));
    h.run_steps(3);
    let mut inputs: Vec<_> = h.get_all_by_role(Role::TextInput).collect();
    inputs.sort_by(|a, b| {
        a.rect()
            .min
            .y
            .total_cmp(&b.rect().min.y)
            .then_with(|| a.rect().min.x.total_cmp(&b.rect().min.x))
    });
    // Last TextInput is the newly added header's Value cell.
    inputs.last().unwrap().click();
    h.run_steps(2);
    h.event(egui::Event::Text("Bearer ".into()));
    h.run_steps(2);
    h.event(egui::Event::Text("{{tok}}".into()));
    h.run_steps(3);
    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .contains("Authorization: Bearer {{tok}}\n")
    );

    // Switch to Vertical split so the full card (URL, Headers table, and Body) fits without scrolling.
    click(&mut h, "Vertical");

    // Type a JSON body into the card's Body text field.
    type_into_focused_editor(&mut h, "{\"ok\":true}");
    let buf_text = h.state().workspace.buffer().unwrap().text().to_owned();
    assert!(
        buf_text.contains("\n\n{\"ok\":true}"),
        "unexpected buffer text after typing body: {buf_text:?}"
    );

    // Send via Ctrl+Enter and verify the server received every structured edit.
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let received = server.received();
    assert_eq!(received.method, "POST");
    assert_eq!(received.path, "/items/42");
    assert_eq!(received.header("accept"), Some("text/plain"));
    assert_eq!(received.header("x-remove"), None);
    assert_eq!(received.header("authorization"), Some("Bearer secret-42"));
    assert_eq!(received.body, "{\"ok\":true}");
}

#[test]
fn card_body_toggle_on_get_and_malformed_card_fallback_upgrade() {
    let source = "### Fetch\nGET https://example.test/data\n\n### Broken\nGET\n";
    let dir = workspace(&[("mix.http", source)]);
    let mut h = harness(dir.path());
    click(&mut h, "mix.http");

    // Expand bodyless GET card -> `+ Body` button reveals and focuses the Body field.
    click(&mut h, "Fetch");
    assert_eq!(h.query_all_by_role(Role::MultilineTextInput).count(), 0);
    click(&mut h, "+ Body");
    assert_eq!(h.query_all_by_role(Role::MultilineTextInput).count(), 1);
    h.event(egui::Event::Text("custom-payload".into()));
    h.run_steps(3);
    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .contains("GET https://example.test/data\n\ncustom-payload\n### Broken\n")
    );

    // Collapse Fetch and expand malformed Broken card -> renders fallback raw editor.
    click(&mut h, "Fetch");
    click(&mut h, "Broken");
    assert_eq!(h.query_all_by_role(Role::MultilineTextInput).count(), 1);
    assert!(h.query_by_label("HEADERS").is_none());

    // Fixing the malformed block transitions it directly to the structured card view!
    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    h.key_press(egui::Key::ArrowUp);
    h.key_press(egui::Key::End);
    h.event(egui::Event::Text(" https://example.test/fixed".into()));
    h.run_steps(3);
    let broken_buf = h.state().workspace.buffer().unwrap().text().to_owned();
    assert!(
        h.query_by_label("ERR").is_none(),
        "expected malformed block to become valid, buffer was: {broken_buf:?}"
    );
    assert!(h.query_by_label("HEADERS").is_some());
    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .contains("### Broken\nGET https://example.test/fixed")
    );
}

#[test]
fn request_panel_and_cards_follow_explorer_icon_layout_and_filter_escape() {
    let dir = workspace(&[
        ("empty.http", ""),
        (
            "api/endpoints.http",
            "### List items\nGET https://api.test/items\n\n### Create item\nPOST https://api.test/items\n",
        ),
    ]);
    let mut h = harness(dir.path());

    // Empty .http file uses the compact icon `+ Request` button and upgrades to Cards on click.
    click(&mut h, "empty.http");
    let raw_add_rect = h.get_by_label("+ Request").rect();
    assert!(
        (raw_add_rect.width() - 22.0).abs() <= 1.0 && (raw_add_rect.height() - 22.0).abs() <= 1.0,
        "empty-file + Request should be a 22x22 icon button: {raw_add_rect:?}"
    );
    click(&mut h, "+ Request");
    assert!(!h.state().cards.is_raw_fallback(Path::new("empty.http")));
    assert!(h.query_by_label("New request").is_some());

    // Open nested multi-request file and verify panel header + action bar + card icon geometry.
    click(&mut h, "endpoints.http");
    let path_rect = h.get_by_label("api/endpoints.http").rect();
    let summary_rect = h.get_by_label("2 requests").rect();
    let cards_rect = h.get_by_label("Cards").rect();
    let raw_rect = h.get_by_label("Raw").rect();
    assert!(
        path_rect.max.x < summary_rect.min.x
            && summary_rect.max.x < cards_rect.min.x
            && cards_rect.max.x <= raw_rect.min.x
            && raw_rect.max.x <= 1000.0,
        "panel header items should align left-to-right cleanly: path={path_rect:?}, summary={summary_rect:?}, cards={cards_rect:?}, raw={raw_rect:?}"
    );

    let filter_rect = editor_text_inputs(&h)[0].rect();
    let expand_rect = h.get_by_label("Expand all").rect();
    let collapse_rect = h.get_by_label("Collapse all").rect();
    let add_rect = h.get_by_label("+ Request").rect();
    for (name, rect) in [
        ("Expand all", expand_rect),
        ("Collapse all", collapse_rect),
        ("+ Request", add_rect),
    ] {
        assert!(
            (rect.width() - 22.0).abs() <= 1.0 && (rect.height() - 22.0).abs() <= 1.0,
            "{name} should be a compact 22x22 Explorer-style icon button: {rect:?}"
        );
    }
    assert!(
        filter_rect.max.x < expand_rect.min.x
            && expand_rect.max.x < collapse_rect.min.x
            && collapse_rect.max.x < add_rect.min.x
            && add_rect.max.x <= 1000.0,
        "action bar should place filter on left and icon buttons on right: filter={filter_rect:?}, expand={expand_rect:?}, collapse={collapse_rect:?}, add={add_rect:?}"
    );

    // Per-card Pin uses a compact 26x26 icon button and Send uses a labeled 26px-high pill.
    let mut card_pins: Vec<_> = h.get_all_by_label("Pin").collect();
    card_pins.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    let mut sends: Vec<_> = h.get_all_by_label("Send").collect();
    sends.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    let first_title_rect = h.get_by_label("List items").rect();
    let first_pin_rect = card_pins[0].rect();
    let first_send_rect = sends[0].rect();
    assert!(
        (first_pin_rect.width() - 26.0).abs() <= 1.0
            && (first_pin_rect.height() - 26.0).abs() <= 1.0
            && first_send_rect.width() >= 60.0
            && (first_send_rect.height() - 26.0).abs() <= 1.0,
        "card Pin should be a 26x26 icon button and Send a 26px-high labeled pill: pin={first_pin_rect:?}, send={first_send_rect:?}"
    );
    assert!(
        first_title_rect.max.x < first_pin_rect.min.x
            && first_pin_rect.max.x < first_send_rect.min.x,
        "card Pin and Send icons should sit to the right of title: title={first_title_rect:?}, pin={first_pin_rect:?}, send={first_send_rect:?}"
    );

    // Escape clears a focused card filter, and empty query state offers Clear filter.
    editor_text_inputs(&h)[0].click();
    h.run_steps(2);
    h.event(egui::Event::Text("zzzz".into()));
    h.run_steps(3);
    assert!(h.query_by_label("No matching requests").is_some());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("List items").is_some());
    assert!(h.query_by_label("Create item").is_some());

    // Vertical split keeps panel header and card action bar cleanly separated.
    click(&mut h, "Vertical");
    let v_filter = editor_text_inputs(&h)[0].rect();
    let v_expand = h.get_by_label("Expand all").rect();
    let v_add = h.get_by_label("+ Request").rect();
    let v_resp = h.get_by_label("RESPONSE").rect();
    assert!(
        v_filter.max.x < v_expand.min.x && v_add.max.x < v_resp.min.x,
        "vertical split action bar should stay inside request pane: filter={v_filter:?}, expand={v_expand:?}, add={v_add:?}, resp={v_resp:?}"
    );
}

#[test]
fn card_draft_validation_feedback_survives_blur_and_shifts_on_header_delete() {
    let dir = workspace(&[(
        "req.http",
        "### Fetch\nGET https://api.test/items\nX-First: 1\nX-Second: 2\n",
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "req.http");

    // Helper to list editor TextInputs sorted top-to-bottom, left-to-right:
    // [0] filter, [1] URL, [2] X-First, [3] 1, [4] X-Second, [5] 2
    let sorted_inputs = |h: &Harness<'_, ReqDeckApp>| -> Vec<egui::Rect> {
        editor_text_inputs(h)
            .into_iter()
            .map(|n| n.rect())
            .collect()
    };

    // 1. Enter a space in URL -> inline validation appears and survives losing focus.
    let inputs = sorted_inputs(&h);
    h.input_mut()
        .events
        .push(egui::Event::PointerMoved(inputs[1].center()));
    h.get_all_by_role(Role::TextInput)
        .find(|n| n.rect() == inputs[1])
        .unwrap()
        .click();
    h.run_steps(2);
    h.key_press(egui::Key::End);
    h.event(egui::Event::Text(" bad".into()));
    h.run_steps(3);
    assert!(
        h.query_by_label("URL cannot contain spaces · Esc to revert")
            .is_some()
    );
    // Click filter bar to blur URL -> invalid draft stays visible (not silently reverted!).
    let inputs = sorted_inputs(&h);
    h.get_all_by_role(Role::TextInput)
        .find(|n| n.rect() == inputs[0])
        .unwrap()
        .click();
    h.run_steps(3);
    assert!(
        h.query_by_label("URL cannot contain spaces · Esc to revert")
            .is_some()
    );
    // Focus URL and press Escape -> reverts cleanly.
    let inputs = sorted_inputs(&h);
    h.get_all_by_role(Role::TextInput)
        .find(|n| n.rect() == inputs[1])
        .unwrap()
        .click();
    h.run_steps(2);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(
        h.query_by_label("URL cannot contain spaces · Esc to revert")
            .is_none()
    );

    // 2. Make second header name invalid (`X-Second:bad`), then delete the FIRST header:
    // the invalid draft on the second header must shift cleanly to index 0 instead of vanishing.
    let inputs = sorted_inputs(&h);
    h.get_all_by_role(Role::TextInput)
        .find(|n| n.rect() == inputs[4])
        .unwrap()
        .click();
    h.run_steps(2);
    h.key_press(egui::Key::End);
    h.event(egui::Event::Text(":bad".into()));
    h.run_steps(3);
    assert!(
        h.query_by_label("Header name cannot contain ':' · Esc to revert")
            .is_some()
    );

    // Click the first header's `×` remove button (topmost `×`).
    let mut remove_buttons: Vec<_> = h.get_all_by_label("×").collect();
    remove_buttons.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    remove_buttons[0].click();
    h.run_steps(3);
    assert!(
        !h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .contains("X-First")
    );
    assert!(
        h.query_by_label("Header name cannot contain ':' · Esc to revert")
            .is_some(),
        "deleting header 0 should shift and preserve header 1's draft"
    );

    // 3. Add pending header and type ONLY a value -> warns that a header name is required.
    click(&mut h, "+ Header");
    let inputs = sorted_inputs(&h);
    h.get_all_by_role(Role::TextInput)
        .find(|n| n.rect() == *inputs.last().unwrap())
        .unwrap()
        .click();
    h.run_steps(2);
    h.event(egui::Event::Text("orphan-value".into()));
    h.run_steps(3);
    assert!(
        h.query_by_label("Enter a header name to save this header")
            .is_some()
    );
}

#[test]
fn rapid_header_toggle_never_triggers_inline_rename() {
    let dir = workspace(&[(
        "multi.http",
        "### Alpha\nGET https://api.test/a\n\n### Beta\nGET https://api.test/b\n",
    )]);
    let root = dir.path().to_path_buf();
    let mut h = Harness::builder()
        .with_size([1000.0, 700.0])
        .with_step_dt(1.0 / 60.0)
        .with_max_steps(60)
        .build_eframe(move |cc| {
            let mut app = ReqDeckApp::new(Some(root));
            app.init_context(&cc.egui_ctx);
            app
        });
    h.run_steps(3);
    click(&mut h, "multi.http");

    // Click title "Alpha" to expand, then immediately click far right of the header bar to collapse.
    let title_rect = h.get_by_label("Alpha").rect();
    let curl_rect = {
        let mut curls: Vec<_> = h.get_all_by_label("Copy as cURL").collect();
        curls.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
        curls[0].rect()
    };
    let empty_header_spot = egui::pos2(curl_rect.min.x - 24.0, title_rect.center().y);

    h.get_by_label("Alpha").click();
    h.run_steps(2);
    assert!(h.query_by_label("HEADERS").is_some());

    // Rapid second click on the header away from the title should collapse, NOT rename!
    h.input_mut()
        .events
        .push(egui::Event::PointerMoved(empty_header_spot));
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: empty_header_spot,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(1);
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: empty_header_spot,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(3);

    assert!(h.query_by_label("HEADERS").is_none());
    assert_eq!(
        editor_text_inputs(&h).len(),
        1,
        "only card filter input should exist; rapid header collapse must not open rename"
    );
}

#[test]
fn hovering_variable_placeholders_shows_provenance_and_masks_env_secrets() {
    let dir = workspace(&[
        ("env/dev.env", "api_secret=super-secret\n"),
        (
            "api.http",
            "### Get users\n@base = https://api.test\nGET {{base}}/users\nAuthorization: Bearer {{api_secret}}\nX-Pkg: {{$env.CARGO_PKG_NAME}}\n",
        ),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "Environment");
    click(&mut h, "dev");
    click(&mut h, "api.http");

    // Inputs in top-to-bottom, left-to-right order:
    // 0: preamble, 1: URL, 2: header0 name, 3: header0 value, 4: header1 name, 5: header1 value.
    let inputs: Vec<_> = editor_text_inputs(&h)
        .into_iter()
        .map(|node| node.rect())
        .collect();
    let url_rect = inputs[1];
    h.hover_at(egui::pos2(url_rect.min.x + 10.0, url_rect.center().y));
    h.run_steps(4);
    assert!(
        h.query_by_label("File variable · @var in this .http file")
            .is_some()
    );

    let value_rect = inputs[3];
    h.hover_at(egui::pos2(value_rect.min.x + 80.0, value_rect.center().y));
    h.run_steps(4);
    assert!(h.query_by_label("Environment · env/dev.env").is_some());
    assert!(h.query_by_label("••••••  masked").is_some());
    assert!(h.query_by_label("super-secret").is_none());

    let proc_rect = inputs[5];
    h.hover_at(egui::pos2(proc_rect.min.x + 20.0, proc_rect.center().y));
    h.run_steps(4);
    assert!(
        h.query_by_label("Process environment · $env.CARGO_PKG_NAME")
            .is_some()
    );
}

#[test]
fn hovering_variable_referencing_env_secret_masks_nested_secret_value() {
    let dir = workspace(&[
        ("env/dev.env", "api_token=super-secret-value\n"),
        (
            "api.http",
            "### Get users\n@auth = Bearer {{api_token}}\nGET https://api.test/users\nAuthorization: {{auth}}\n",
        ),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "Environment");
    click(&mut h, "dev");
    click(&mut h, "api.http");

    let inputs: Vec<_> = editor_text_inputs(&h)
        .into_iter()
        .map(|node| node.rect())
        .collect();

    // Hover `{{auth}}` in the Authorization header value (4th input: preamble, URL, name, value).
    let value_rect = inputs[3];
    h.hover_at(egui::pos2(value_rect.min.x + 20.0, value_rect.center().y));
    h.run_steps(4);
    assert!(
        h.query_by_label("File variable · @var in this .http file")
            .is_some()
    );
    assert!(h.query_by_label("••••••  masked").is_some());
    assert!(
        h.query_by_label("References a secret value and is masked in hover previews.")
            .is_some()
    );
    assert!(h.query_by_label("Bearer super-secret-value").is_none());
    assert!(h.query_by_label("super-secret-value").is_none());
}

#[test]
fn typing_into_hovered_variable_field_in_cards_view_does_not_panic() {
    let dir = workspace(&[(
        "api.http",
        "### Get users\n@base = https://api.test\nGET https://a\nX-Val: a\n",
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");

    let inputs = editor_text_inputs(&h);

    // Click and hover near the right side of the short URL, then extend it with a placeholder
    // whose span lies beyond the pre-edit text length.
    let url_rect = inputs[1].rect();
    let val_rect = inputs[3].rect();
    inputs[1].click();
    drop(inputs);
    h.run_steps(2);
    h.key_press(egui::Key::End);
    let url_hover = egui::pos2(url_rect.min.x + 110.0, url_rect.center().y);
    h.hover_at(url_hover);
    h.event(egui::Event::Text("/{{base}}".into()));
    h.run_steps(3);
    assert!(
        h.query_by_label("File variable · @var in this .http file")
            .is_some()
    );

    // Repeat on the existing header value input (`a` -> `a {{base}}`) while hovering past byte 1.
    let inputs = editor_text_inputs(&h);
    inputs[3].click();
    drop(inputs);
    h.run_steps(2);
    h.key_press(egui::Key::End);
    let val_hover = egui::pos2(val_rect.min.x + 40.0, val_rect.center().y);
    h.hover_at(val_hover);
    h.event(egui::Event::Text(" {{base}}".into()));
    h.run_steps(3);
    assert!(
        h.query_by_label("File variable · @var in this .http file")
            .is_some()
    );
}

#[test]
fn raw_mode_shows_contextual_send_button_in_editor_header() {
    let server = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
    let dir = workspace(&[(
        "ping.http",
        &format!("### Ping\nGET {}/raw-ping\n", server.url),
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "ping.http");

    // In Cards view, Send lives on the card header (not in the editor header).
    let cards_rect = h.get_by_label("Cards").rect();
    let card_send_rect = h.get_by_label("Send").rect();
    assert!(
        card_send_rect.min.y > cards_rect.max.y,
        "Cards view should only show per-card Send below the editor header: cards={cards_rect:?}, send={card_send_rect:?}"
    );

    // Switching to Raw view shows a contextual Send button on Row 2 of the editor header,
    // cleanly below Row 1 (`Cards | Raw`) and above the editor body.
    click(&mut h, "Raw");
    let raw_rect = h.get_by_label("Raw").rect();
    let raw_send_rect = h.get_by_label("Send").rect();
    let editor_rect = h.get_by_role(Role::MultilineTextInput).rect();
    assert!(
        raw_send_rect.min.y >= raw_rect.max.y && raw_send_rect.max.y <= editor_rect.min.y,
        "Raw view Send button should sit on editor header Row 2 between Cards|Raw and the editor body: raw={raw_rect:?}, send={raw_send_rect:?}, editor={editor_rect:?}"
    );

    click(&mut h, "Send");
    wait_for_response(&mut h);
    let received = server.received();
    assert_eq!(received.method, "GET");
    assert_eq!(received.path, "/raw-ping");
}

#[test]
fn raw_mode_word_wrap_toggle_wraps_lines_and_persists() {
    let long_url = format!(
        "https://api.example.test/v1/items?token={}",
        "a".repeat(260)
    );
    let dir = workspace(&[
        ("long.http", &format!("### Long URL\nGET {long_url}\n")),
        ("notes.txt", "plain text file\n"),
    ]);
    let state_dir = tempfile::tempdir().unwrap();
    let state_path = state_dir.path().join("state.json");

    {
        let mut h = harness_with_state(Some(dir.path()), Some(&state_path));
        click(&mut h, "long.http");

        // Word wrap button is only shown in Raw mode, not Cards mode.
        assert!(h.query_by_label("Editor word wrap").is_none());

        click(&mut h, "Raw");
        assert!(!h.state().prefs.editor_word_wrap);
        assert_eq!(h.query_all_by_label("Editor word wrap").count(), 1);

        click(&mut h, "Editor word wrap");
        assert!(h.state().prefs.editor_word_wrap);

        // Non-.http files also render exactly one word wrap button.
        click(&mut h, "notes.txt");
        assert_eq!(h.query_all_by_label("Editor word wrap").count(), 1);

        // Reloading with the same state file restores word wrap and Raw mode.
    }

    let h = harness_with_state(Some(dir.path()), Some(&state_path));
    assert!(h.state().prefs.editor_word_wrap);
    assert_eq!(h.state().prefs.editor_mode, EditorViewMode::Raw);
}

#[test]
fn card_header_click_and_append_sync_cursor_and_response_panel() {
    let server = TestServer::start(200, "application/json", r#"{"card":"first"}"#).unwrap();
    let content = format!(
        "### First\nGET {url}/first\n\n### Second\nGET {url}/second\n",
        url = server.url
    );
    let second_offset = content.find("### Second").unwrap();
    let dir = workspace(&[("multi.http", &content)]);
    let mut h = harness(dir.path());
    click(&mut h, "multi.http");

    // Send the first card (multi-block files open collapsed; click first Send button).
    let mut sends: Vec<_> = h.get_all_by_label("Send").collect();
    sends.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    sends[0].click();
    drop(sends);
    h.run_steps(2);
    wait_for_response(&mut h);
    assert!(
        h.state().session.response.response.is_some(),
        "First card response should be shown"
    );

    // Clicking the second card's header must update cursor_index and sync the response panel.
    click(&mut h, "Second");
    assert_eq!(h.state().workspace.cursor_index(), second_offset);
    assert!(
        h.state().session.response.response.is_none(),
        "Response panel should switch away from First when Second header is clicked"
    );

    // Clicking the first card's header restores cursor_index and First's cached response.
    click(&mut h, "First");
    assert_eq!(h.state().workspace.cursor_index(), 0);
    assert!(
        h.state().session.response.response.is_some(),
        "Response panel should restore First's cached response on header click"
    );

    // Appending a new card must also update cursor_index to the newly appended block
    // and clear the response panel.
    click(&mut h, "+ Request");
    let new_text = h.state().workspace.buffer().unwrap().text().to_owned();
    let third_offset = new_text.find("### New request").unwrap();
    assert!(
        h.state().workspace.cursor_index() >= third_offset,
        "cursor_index {} should be inside the newly appended block (starts at {third_offset})",
        h.state().workspace.cursor_index()
    );
    assert!(h.state().session.response.response.is_none());
}

#[test]
fn cards_raw_fallback_shows_variable_tooltip_on_hover() {
    let dir = workspace(&[(
        "draft.http",
        "@base = https://api.test\n@url = {{base}}/items\n",
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "draft.http");
    assert_eq!(h.state().prefs.editor_mode, EditorViewMode::Cards);
    assert!(
        h.state()
            .cards
            .is_raw_fallback(h.state().workspace.buffer().unwrap().path())
    );

    let input_rect = h.get_by_role(Role::MultilineTextInput).rect();
    // Line 2 is `@url = {{base}}/items`; hover over `{{base}}` on the second line.
    h.hover_at(egui::pos2(input_rect.min.x + 80.0, input_rect.min.y + 26.0));
    h.run_steps(4);
    assert!(
        h.query_by_label("File variable · @var in this .http file")
            .is_some(),
        "Raw fallback editor in Cards view should show variable hover tooltip"
    );
}

#[test]
fn raw_mode_gutter_play_button_sends_individual_request_without_moving_cursor() {
    let server = TestServer::start(200, "application/json", r#"{"which":"second"}"#).unwrap();
    let dir = workspace(&[(
        "multi.http",
        &format!(
            "### First\nGET http://127.0.0.1:1/never-called\n\n### Second\nPOST {}/second\n",
            server.url
        ),
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "multi.http");
    click(&mut h, "Raw");

    // Multi-request file in Raw mode shows "Send All" in the header and per-request gutter buttons.
    assert!(h.query_by_label("Send All").is_some());
    assert!(h.query_by_label("Send: First").is_some());
    assert!(h.query_by_label("Send: Second").is_some());

    // Cursor stays at the top (First request), yet clicking Second's gutter play icon sends Second.
    assert_eq!(h.state().workspace.cursor_index(), 0);
    click(&mut h, "Send: Second");
    wait_for_response(&mut h);

    let received = server.received();
    assert_eq!(received.method, "POST");
    assert_eq!(received.path, "/second");
    let body = h
        .state()
        .session
        .response
        .response
        .as_ref()
        .expect("response panel should stay on the gutter-sent request");
    assert!(String::from_utf8_lossy(&body.body).contains("second"));
}

#[test]
fn raw_mode_single_request_send_and_shortcut_work_from_preamble_cursor() {
    let server1 = TestServer::start(200, "application/json", r#"{"via":"button"}"#).unwrap();
    let server2 = TestServer::start(200, "application/json", r#"{"via":"shortcut"}"#).unwrap();
    let dir = workspace(&[
        (
            "btn.http",
            &format!(
                "@host = {}\n# preamble comment\n\n### Only\nGET {{{{host}}}}/only\n",
                server1.url
            ),
        ),
        (
            "key.http",
            &format!(
                "@host = {}\n# preamble comment\n\n### Only\nGET {{{{host}}}}/shortcut\n",
                server2.url
            ),
        ),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "btn.http");
    click(&mut h, "Raw");

    // Cursor starts at index 0 (in the preamble above `### Only`).
    assert_eq!(h.state().workspace.cursor_index(), 0);
    click(&mut h, "Send");
    wait_for_response(&mut h);
    assert_eq!(server1.received().path, "/only");
    let resp = h
        .state()
        .session
        .response
        .response
        .as_ref()
        .expect("single-request response should remain visible with cursor in preamble");
    assert!(String::from_utf8_lossy(&resp.body).contains("button"));

    // Ctrl+Enter from preamble on a single-request file should also send without moving cursor.
    click(&mut h, "key.http");
    assert_eq!(h.state().workspace.cursor_index(), 0);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    assert_eq!(server2.received().path, "/shortcut");
    let resp = h
        .state()
        .session
        .response
        .response
        .as_ref()
        .expect("single-request Ctrl+Enter response should remain visible");
    assert!(String::from_utf8_lossy(&resp.body).contains("shortcut"));
}

#[test]
fn raw_mode_send_all_executes_sequentially_and_continues_on_4xx_without_assertion() {
    let server1 = TestServer::start(200, "application/json", r#"{"token":"tok-42"}"#).unwrap();
    let server2 = TestServer::start(404, "application/json", r#"{"error":"not found"}"#).unwrap();
    let server3 = TestServer::start(200, "application/json", r#"{"done":true}"#).unwrap();
    let dir = workspace(&[(
        "flow.http",
        &format!(
            "### Login\n# @name login\nPOST {}/login\n\n### Missing resource\nGET {}/missing\nAuthorization: Bearer {{{{login.response.body.token}}}}\n\n### Finalize\nGET {}/done\n",
            server1.url, server2.url, server3.url
        ),
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "flow.http");
    click(&mut h, "Raw");

    click(&mut h, "Send All");
    wait_for_response(&mut h);

    let r1 = server1.received();
    let r2 = server2.received();
    let r3 = server3.received();
    assert_eq!(r1.path, "/login");
    assert_eq!(r2.path, "/missing");
    assert_eq!(r2.header("Authorization"), Some("Bearer tok-42"));
    assert_eq!(r3.path, "/done");
    assert_eq!(h.state().status, "Sent all 3 requests");
}

#[test]
fn raw_mode_send_all_stops_on_failed_expect_assertion() {
    let server1 = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
    let server2 = TestServer::start(500, "application/json", r#"{"ok":false}"#).unwrap();
    let listener3 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener3.set_nonblocking(true).unwrap();
    let port3 = listener3.local_addr().unwrap().port();

    let dir = workspace(&[
        (
            "checks.http",
            &format!(
                "### Step 1\n# @name step1\nGET {}/step1\n\n### Step 2\n# @name step2\nGET {}/step2\n\n### Step 3\n# @name step3\nGET http://127.0.0.1:{port3}/step3\n",
                server1.url, server2.url
            ),
        ),
        (
            "checks.http.js",
            r#"
request("step2", {
  after(res) {
    test("must be 200", () => {
      expect(res.status).toBe(200);
    });
  }
});
"#,
        ),
    ]);
    let mut h = harness(dir.path());
    // Pre-trust the workspace so Send All runs scripts immediately without the trust modal.
    let ws_root = h.state().workspace.root().unwrap().to_path_buf();
    h.state_mut().state.trust_workspace(&ws_root);
    click(&mut h, "checks.http");
    click(&mut h, "Raw");

    click(&mut h, "Send All");
    wait_for_response(&mut h);

    assert_eq!(server1.received().path, "/step1");
    assert_eq!(server2.received().path, "/step2");
    assert!(
        listener3.accept().is_err(),
        "Step 3 must not execute after Step 2 failed an expect() assertion"
    );
    assert_eq!(
        h.state().status,
        "Send All stopped at 2/3 · 1 assertion failed"
    );
}

#[test]
fn raw_mode_send_all_stops_on_pre_send_error() {
    let server1 = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
    let listener3 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener3.set_nonblocking(true).unwrap();
    let port3 = listener3.local_addr().unwrap().port();

    let dir = workspace(&[(
        "broken.http",
        &format!(
            "### Step 1\nGET {}/step1\n\n### Step 2\nGET https://{{{{missing_host}}}}/step2\n\n### Step 3\nGET http://127.0.0.1:{port3}/step3\n",
            server1.url
        ),
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "broken.http");
    click(&mut h, "Raw");

    click(&mut h, "Send All");
    wait_for_response(&mut h);

    assert_eq!(server1.received().path, "/step1");
    assert!(
        listener3.accept().is_err(),
        "Step 3 must not execute after Step 2 failed before sending"
    );
    assert_eq!(
        h.state().status,
        "Send All stopped at 2/3 · request not sent"
    );
}

#[test]
fn vertical_split_two_row_editor_header_never_overlaps_for_http_raw_or_js_sidecar() {
    let dir = workspace(&[
        (
            "auth0-management-api/get-token.http",
            "\n### Get token Management API WWWWWWWWWWWWWWWW\n# @name get_token\nPOST https://example.test/oauth/token\nContent-Type: application/json\n\n{\"grant\":\"client_credentials\"}\n\n### Refresh token Management API WWWWWWWWWWWWWWWW\n# @name get_token\nPOST https://example.test/oauth/refresh\n",
        ),
        (
            "auth0-management-api/get-token.http.js",
            "afterEach((res) => {\n  expect(res.status).toBe(200);\n});\n",
        ),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "get-token.http");
    click(&mut h, "Vertical");

    // 0. Toggling Cards -> Raw -> Cards updates Row 1 summary and Row 2 actions on the SAME frame
    //    (zero 1-frame desync).
    assert!(h.query_by_label("2 requests").is_some());
    assert!(h.query_by_label("Send All").is_none());
    h.get_by_label("Raw").click();
    h.step();
    assert!(
        h.query_by_label("2 requests").is_none() && h.query_by_label("Send All").is_some(),
        "Switching Cards -> Raw must show Row 2 and hide card summary on the click frame"
    );
    h.get_by_label("Cards").click();
    h.step();
    assert!(
        h.query_by_label("2 requests").is_some() && h.query_by_label("Send All").is_none(),
        "Switching Raw -> Cards must hide Row 2 and restore card summary on the click frame"
    );
    click(&mut h, "Raw");

    // 1. Default sidebar-open 1000x700 vertical split (~268 px inner editor width):
    //    Row 1 compacts the sidecar pill so Modified + clickable sidecar pill stay visible & inside
    //    the pane left of Cards|Raw; Row 2 wraps left actions so Syntax & diagnostics stay reachable.
    type_into_focused_editor(&mut h, " ");
    let cards_rect = h.get_by_label("Cards").rect();
    let modified_rect = h.get_by_label("Modified").rect();
    // Pick the editor header sidecar pill (rightmost match, since Explorer also lists it).
    let sidecar_pill_rect = h
        .get_all_by_label("get-token.http.js")
        .map(|node| node.rect())
        .max_by(|a, b| a.min.x.total_cmp(&b.min.x))
        .expect("editor header sidecar pill");
    assert!(
        modified_rect.max.x <= sidecar_pill_rect.min.x
            && sidecar_pill_rect.max.x <= cards_rect.min.x
            && sidecar_pill_rect.width() < 60.0,
        "Narrow sidebar-open Row 1 must compact sidecar pill and keep Modified + sidecar pill left of Cards: modified={modified_rect:?}, pill={sidecar_pill_rect:?}, cards={cards_rect:?}"
    );

    let send_rect = h.get_by_label("Send All").rect();
    let snippets_rect = h.get_by_label("Snippets").rect();
    let syntax_rect = h.get_by_label("Syntax").rect();
    let diag_rect = h.get_by_label("1 warning").rect();
    let wrap_rect = h.get_by_label("Editor word wrap").rect();
    let editor_rect = h.get_by_role(Role::MultilineTextInput).rect();
    let row2_left = [
        ("Send All", send_rect),
        ("Snippets", snippets_rect),
        ("Syntax", syntax_rect),
        ("1 warning", diag_rect),
    ];
    for (name, rect) in &row2_left {
        assert!(
            rect.min.y >= cards_rect.max.y
                && rect.max.y <= editor_rect.min.y
                && rect.max.x <= wrap_rect.min.x
                && !rect.intersects(wrap_rect),
            "Narrow sidebar-open Row 2 `{name}` must stay reachable between Row 1 and editor without overlapping wrap: rect={rect:?}, wrap={wrap_rect:?}, cards={cards_rect:?}, editor={editor_rect:?}"
        );
    }
    for i in 0..row2_left.len() {
        for j in (i + 1)..row2_left.len() {
            assert!(
                !row2_left[i].1.intersects(row2_left[j].1),
                "Narrow sidebar-open Row 2 `{}` ({:?}) must not overlap `{}` ({:?})",
                row2_left[i].0,
                row2_left[i].1,
                row2_left[j].0,
                row2_left[j].1
            );
        }
    }
    assert!(
        syntax_rect.min.y >= send_rect.max.y || diag_rect.min.y >= send_rect.max.y,
        "Narrow sidebar-open Row 2 should wrap overflow actions onto a second sub-row: send={send_rect:?}, syntax={syntax_rect:?}, diag={diag_rect:?}"
    );

    // 2. Hide sidebar (~540 px editor pane): Row 1 expands full sidecar pill while collapsing
    //    the long parent folder to `…/get-token.http`; Row 2 fits cleanly on one line.
    click(&mut h, "Toggle sidebar");
    let collapsed_path_rect = h.get_by_label("…/get-token.http").rect();
    let modified_rect = h.get_by_label("Modified").rect();
    let sidecar_pill_rect = h.get_by_label("get-token.http.js").rect();
    let cards_rect = h.get_by_label("Cards").rect();
    let raw_rect = h.get_by_label("Raw").rect();
    assert!(
        (sidecar_pill_rect.center().y - cards_rect.center().y).abs() <= 4.0
            && collapsed_path_rect.max.x <= modified_rect.min.x
            && modified_rect.max.x <= sidecar_pill_rect.min.x
            && sidecar_pill_rect.max.x <= cards_rect.min.x
            && cards_rect.max.x <= raw_rect.min.x,
        "Row 1 dirty state must collapse parent dir and keep Modified + sidecar pill left of Cards: path={collapsed_path_rect:?}, modified={modified_rect:?}, pill={sidecar_pill_rect:?}, cards={cards_rect:?}"
    );

    let send_rect = h.get_by_label("Send All").rect();
    let snippets_rect = h.get_by_label("Snippets").rect();
    let syntax_rect = h.get_by_label("Syntax").rect();
    let line_rect = h.get_by_label("line 12").rect();
    let wrap_rect = h.get_by_label("Editor word wrap").rect();
    let editor_rect = h.get_by_role(Role::MultilineTextInput).rect();
    assert!(
        send_rect.min.y >= cards_rect.max.y
            && send_rect.max.y <= editor_rect.min.y
            && send_rect.max.x <= snippets_rect.min.x
            && snippets_rect.max.x <= syntax_rect.min.x
            && syntax_rect.max.x <= line_rect.min.x
            && line_rect.max.x <= wrap_rect.min.x
            && (wrap_rect.max.x - (raw_rect.max.x + 2.0)).abs() <= 1.0,
        "Row 2 controls must sit cleanly below Row 1 with zero overlap: send={send_rect:?}, snippets={snippets_rect:?}, syntax={syntax_rect:?}, line={line_rect:?}, wrap={wrap_rect:?}, cards={cards_rect:?}, raw={raw_rect:?}"
    );

    // 3. Switch to paired `.http.js` via the 1-click pill: Row 2 caps wide-glyph Re-run by
    //    rendered pixel width so Re-run + picker + Snippets + API sit cleanly left of line 1 & wrap.
    click(&mut h, "get-token.http.js");
    let back_pill_rect = h.get_by_label("← get-token.http").rect();
    let rerun_rect = h
        .query_by_label("Re-run Get token Management API WWWWWWWWWWWWWWWW")
        .or_else(|| h.query_by_label("Re-run Refresh token Management API WWWWWWWWWWWWWWWW"))
        .expect("Re-run button should expose full accessible label")
        .rect();
    let picker_rect = h.get_by_label("Choose request to re-run").rect();
    let js_snippets_rect = h.get_by_label("Snippets").rect();
    let api_rect = h.get_by_label("API").rect();
    let js_line_rect = h.get_by_label("line 1").rect();
    let js_wrap_rect = h.get_by_label("Editor word wrap").rect();
    assert!(
        rerun_rect.width() < 200.0
            && rerun_rect.min.y >= back_pill_rect.max.y
            && rerun_rect.max.x <= picker_rect.min.x
            && picker_rect.max.x <= js_snippets_rect.min.x
            && js_snippets_rect.max.x <= api_rect.min.x
            && api_rect.max.x <= js_line_rect.min.x
            && js_line_rect.max.x <= js_wrap_rect.min.x,
        "JS Row 2 controls must cap Re-run by pixel width and never overlap line/wrap: back={back_pill_rect:?}, rerun={rerun_rect:?}, picker={picker_rect:?}, snippets={js_snippets_rect:?}, api={api_rect:?}, line={js_line_rect:?}, wrap={js_wrap_rect:?}"
    );
}

#[test]
fn raw_mode_form_urlencoded_folding_and_header_in_body_warning_pill() {
    let server1 = TestServer::start(200, "application/json", r#"{"ok":1}"#).unwrap();
    let server2 = TestServer::start(200, "application/json", r#"{"ok":2}"#).unwrap();
    let dir = workspace(&[
        (
            "oauth.http",
            &format!(
                "@aud = https://api.example.com/\n\
                 ### First\n\
                 POST {}/token1\n\
                 Content-Type: application/x-www-form-urlencoded\n\n\
                 grant_type=client_credentials&audience={{{{aud}}}}\n\n\
                 ### Second\n\
                 POST {}/token2\n\
                 Content-Type: application/x-www-form-urlencoded\n\n\
                 grant_type=client_credentials\n  &audience={{{{aud}}}}\n\n",
                server1.url, server2.url
            ),
        ),
        (
            "spaced.http",
            "### Broken header gap\nPOST https://api.test/oauth/token\n\nContent-Type: application/x-www-form-urlencoded\n\na=1\n",
        ),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "oauth.http");
    click(&mut h, "Raw");

    click(&mut h, "Send: First");
    wait_for_response(&mut h);
    assert_eq!(
        server1.received().body,
        "grant_type=client_credentials&audience=https://api.example.com/"
    );

    click(&mut h, "Send: Second");
    wait_for_response(&mut h);
    assert_eq!(
        server2.received().body,
        "grant_type=client_credentials&audience=https://api.example.com/"
    );

    // A blank line between POST URL and Content-Type surfaces a clickable warning pill.
    click(&mut h, "spaced.http");
    assert!(h.query_by_label("1 warning").is_some());
    click(&mut h, "1 warning");
    let line = {
        let app = h.state();
        let st = app.code_editors.get(Path::new("spaced.http")).unwrap();
        st.line_index.byte_to_line(st.selection.head) + 1
    };
    assert_eq!(line, 4, "warning jump should land on Content-Type line");
}

#[test]
fn card_body_editor_supports_enter_and_preserves_separator_before_next_block() {
    let dir = workspace(&[(
        "form.http",
        "### First\nPOST https://api.test/a\nContent-Type: text/plain\n\nline1\n\n### Second\nGET https://api.test/b\n",
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "form.http");
    click(&mut h, "First");

    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    h.key_press(egui::Key::End);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    h.event(egui::Event::Text("line2".into()));
    h.run_steps(3);

    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "### First\nPOST https://api.test/a\nContent-Type: text/plain\n\nline1\nline2\n\n### Second\nGET https://api.test/b\n"
    );
}
