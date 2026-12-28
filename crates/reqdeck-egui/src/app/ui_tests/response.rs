use super::*;

fn click_response_action(h: &mut Harness<'_, ReqDeckApp>, label: &str) {
    click(h, "Response actions");
    click(h, label);
}

#[test]
fn named_request_caches_response_for_cross_file_bearer_token_and_clears_via_popover() {
    let auth_server =
        TestServer::start(200, "application/json", r#"{"access_token":"tok-abc-123"}"#).unwrap();
    let api_server = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
    let dir = workspace(&[
        (
            "auth/login.http",
            &format!(
                "### get token\n# @name getToken\nPOST {}/token\nContent-Type: application/json\n\n{{\"grant\":\"demo\"}}\n",
                auth_server.url
            ),
        ),
        (
            "users.http",
            &format!(
                "@token = {{{{auth/login.http#getToken.response.body.access_token}}}}\n\n### List users\nGET {}/users\nAuthorization: Bearer {{{{token}}}}\nX-From-Header: {{{{auth/login.http#getToken.response.headers.x-test}}}}\n",
                api_server.url
            ),
        ),
    ]);
    let mut h = harness(dir.path());

    // Sending users.http before getToken runs fails cleanly before any network call.
    click(&mut h, "users.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(4);
    assert!(
        h.state()
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("'getToken' in auth/login.http has not been run yet")
    );
    assert!(h.query_by_label("Session (1)").is_none());

    // Run get token in auth/login.http -> response is cached in memory.
    click(&mut h, "login.http");
    assert!(h.query_by_label("@getToken").is_some());
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = auth_server.received();
    assert_eq!(h.state().workspace.cached_responses().len(), 1);
    assert!(h.query_by_label("Session (1)").is_some());
    assert!(h.query_by_label("Cached as @getToken").is_some());

    // Send users.http -> receives Bearer token and response header extracted from getToken.
    click(&mut h, "users.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let received = api_server.received();
    assert_eq!(received.header("authorization"), Some("Bearer tok-abc-123"));
    assert_eq!(received.header("x-from-header"), Some("yes"));

    // Open Session (1) popover and clear all session state.
    click(&mut h, "Session (1)");
    assert!(h.query_by_label("auth/login.http#getToken").is_some());
    click(&mut h, "Clear all");
    assert!(h.state().workspace.cached_responses().is_empty());
    assert!(h.query_by_label("Session (1)").is_none());

    // Sending users.http after clearing fails cleanly again.
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(4);
    assert!(
        h.state()
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("'getToken' in auth/login.http has not been run yet")
    );
}

#[test]
fn response_panel_renders_idle_error_body_and_headers_with_card_padding() {
    let server = TestServer::start(200, "application/json", r#"{"hello":"world"}"#).unwrap();
    let dir = workspace(&[
        ("ok.http", &format!("### Greet\nGET {}/greet\n", server.url)),
        ("bad.http", "### Missing\nGET {{missing}}/greet\n"),
    ]);
    let mut h = harness(dir.path());

    // Idle state: placeholder sits inside the padded response card relative to the panel header.
    let header_rect = h.get_by_label("RESPONSE").rect();
    let idle_rect = h
        .get_by_label("Place the cursor in a request and press Ctrl+Enter, or click Send.")
        .rect();
    assert!(
        idle_rect.min.x >= header_rect.min.x + 12.0,
        "idle text should have horizontal card padding: header={header_rect:?}, idle={idle_rect:?}"
    );
    assert!(
        idle_rect.min.y >= header_rect.max.y + 10.0,
        "idle text should have vertical card padding: header={header_rect:?}, idle={idle_rect:?}"
    );

    // In vertical split, the empty state wraps cleanly inside the narrow response pane without clipping.
    click(&mut h, "Vertical");
    let v_header_rect = h.get_by_label("RESPONSE").rect();
    let v_title_rect = h.get_by_label("No response yet").rect();
    let v_idle_rect = h
        .get_by_label("Place the cursor in a request and press Ctrl+Enter, or click Send.")
        .rect();
    assert!(
        v_title_rect.min.x >= v_header_rect.min.x
            && v_title_rect.max.x <= 1000.0
            && v_idle_rect.min.x >= v_header_rect.min.x
            && v_idle_rect.max.x <= 1000.0,
        "vertical-split empty state must wrap inside response pane bounds: header={v_header_rect:?}, title={v_title_rect:?}, idle={v_idle_rect:?}"
    );
    click(&mut h, "Horizontal");

    // Error state: error text sits inside the padded response card.
    click(&mut h, "bad.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(4);
    let err_text = h
        .state()
        .session
        .response
        .error
        .clone()
        .expect("response error");
    let header_rect = h.get_by_label("RESPONSE").rect();
    let err_rect = h
        .get_all_by_label(&err_text)
        .map(|node| node.rect())
        .min_by(|a, b| a.min.y.total_cmp(&b.min.y))
        .expect("response error label");
    assert!(
        err_rect.min.x >= header_rect.min.x + 12.0,
        "error text should have horizontal card padding: header={header_rect:?}, err={err_rect:?}"
    );
    assert!(
        err_rect.min.y >= header_rect.max.y + 10.0,
        "error text should have vertical card padding: header={header_rect:?}, err={err_rect:?}"
    );

    // Response Body & Headers tabs in both Horizontal and Vertical split.
    click(&mut h, "ok.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let ws_name = theme::format_workspace_path(h.state().workspace.root().unwrap()).folder_name;
    assert_eq!(
        h.state().session.response.origin,
        format!("{ws_name} · ok.http · Greet · GET · env: None"),
        "response origin should show clean workspace folder name instead of full/verbatim path"
    );
    let _ = server.received();

    for split_label in [None, Some("Vertical")] {
        if let Some(label) = split_label {
            click(&mut h, label);
        }
        click(&mut h, "Body");
        let body_tab_rect = h.get_by_label("Body").rect();
        let body_rect = h.get_by_label("\"hello\": \"world\"").rect();
        assert!(
            body_rect.min.x >= body_tab_rect.min.x + 10.0,
            "body should have horizontal card padding ({split_label:?}): tab={body_tab_rect:?}, body={body_rect:?}"
        );
        assert!(
            body_rect.min.y >= body_tab_rect.max.y + 10.0,
            "body should have vertical card padding ({split_label:?}): tab={body_tab_rect:?}, body={body_rect:?}"
        );

        click(&mut h, "Headers");
        let headers_tab_rect = h.get_by_label("Headers").rect();
        let url_label = format!(
            "URL: {}",
            h.state().session.response.response.as_ref().unwrap().url
        );
        let url_rect = h.get_by_label(&url_label).rect();
        assert!(
            url_rect.min.x >= header_rect.min.x + 12.0,
            "headers should have horizontal card padding ({split_label:?}): header={header_rect:?}, url={url_rect:?}"
        );
        assert!(
            url_rect.min.y >= headers_tab_rect.max.y + 10.0,
            "headers should have vertical card padding ({split_label:?}): tab={headers_tab_rect:?}, url={url_rect:?}"
        );
    }
}

#[test]
fn response_panel_folds_json_filters_and_follows_explorer_icon_layout() {
    let payload = r#"{"user":{"name":"Ada","role":"admin"},"tags":["rust","egui"]}"#;
    let server = TestServer::start(200, "application/json", payload).unwrap();
    let dir = workspace(&[(
        "profile.http",
        &format!("### Profile\nGET {}/profile\n", server.url),
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "profile.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server.received();

    // Unified response header icon buttons match Explorer's compact 22x22 geometry.
    for label in [
        "Horizontal",
        "Vertical",
        "Filter response",
        "Copy",
        "Response actions",
    ] {
        let rect = h.get_by_label(label).rect();
        assert!(
            (rect.width() - 22.0).abs() <= 1.0 && (rect.height() - 22.0).abs() <= 1.0,
            "{label} should be a 22x22 Explorer-style icon button: {rect:?}"
        );
    }

    // All JSON nodes start expanded.
    assert!(h.query_by_label("\"user\": {").is_some());
    assert!(h.query_by_label("\"name\": \"Ada\",").is_some());
    assert!(h.query_by_label("\"tags\": [").is_some());
    assert!(h.query_by_label("\"rust\",").is_some());

    // Clicking a single JSON object row folds it and displays its summary pill.
    click(&mut h, "\"user\": {");
    assert!(h.query_by_label("\"name\": \"Ada\",").is_none());
    assert!(h.query_by_label("\"user\": { … 2 keys },").is_some());
    // Sibling array stays expanded.
    assert!(h.query_by_label("\"rust\",").is_some());

    // Clicking the folded row unfolds it again.
    click(&mut h, "\"user\": { … 2 keys },");
    assert!(h.query_by_label("\"name\": \"Ada\",").is_some());

    // Collapse JSON folds nested containers while keeping root keys visible.
    click_response_action(&mut h, "Collapse JSON");
    assert!(h.query_by_label("\"user\": { … 2 keys },").is_some());
    assert!(h.query_by_label("\"tags\": [ … 2 items ]").is_some());
    assert!(h.query_by_label("\"name\": \"Ada\",").is_none());
    assert!(h.query_by_label("\"rust\",").is_none());

    // Explorer-style filter bar auto-expands matching branches even while collapsed.
    click(&mut h, "Filter response");
    h.event(egui::Event::Text("egui".into()));
    h.run_steps(3);
    assert!(h.query_by_label("\"egui\"").is_some());
    assert!(h.query_by_label("\"user\": { … 2 keys },").is_none());
    assert!(h.query_by_label("1 match").is_some());

    // Escape clears and closes the response filter bar.
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(!h.state().session.response.body_filter_open);
    assert!(h.state().session.response.body_filter_query.is_empty());

    // Expand JSON unfolds everything back.
    click_response_action(&mut h, "Expand JSON");
    assert!(h.query_by_label("\"name\": \"Ada\",").is_some());
    assert!(h.query_by_label("\"rust\",").is_some());

    // Toggling Raw body switches to the exact received text and hides fold controls.
    click_response_action(&mut h, "Raw body");
    assert!(h.state().session.response.raw);
    assert!(h.query_by_label(payload).is_some());
    assert!(h.query_by_label("Collapse JSON").is_none());

    // Switching back restores foldable JSON.
    click_response_action(&mut h, "Raw body");
    assert!(!h.state().session.response.raw);
    assert!(h.query_by_label("\"user\": {").is_some());

    // Headers tab renders the polished table and supports Explorer-style filtering.
    click(&mut h, "Headers");
    assert!(h.query_by_label("HEADER").is_some());
    assert!(h.query_by_label("VALUE").is_some());
    assert!(h.query_by_label("content-type").is_some());

    click(&mut h, "Filter response");
    h.event(egui::Event::Text("x-test".into()));
    h.run_steps(3);
    assert!(h.query_by_label("x-test").is_some());
    assert!(h.query_by_label("content-type").is_none());
}

#[test]
fn response_word_wrap_wraps_long_json_and_raw_lines_to_fit_panel_width() {
    let long_token = "tok_".to_owned() + &"a".repeat(220);
    let payload = format!(r#"{{"token":"{long_token}"}}"#);
    let server = TestServer::start(200, "application/json", &payload).unwrap();
    let dir = workspace(&[(
        "token.http",
        &format!("### Token\nGET {}/token\n", server.url),
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "token.http");
    // Use Vertical split so the response panel is narrower and long lines clearly wrap.
    click(&mut h, "Vertical");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server.received();

    let row_label = format!("\"token\": \"{long_token}\"");
    assert!(!h.state().session.response.word_wrap);
    let unwrapped_rect = h.get_by_label(&row_label).rect();
    assert!(
        unwrapped_rect.height() <= 22.0,
        "unwrapped JSON row should stay single-line: {unwrapped_rect:?}"
    );

    // Enable Word wrap: long JSON string wraps onto multiple lines inside the panel width.
    click_response_action(&mut h, "Word wrap");
    assert!(h.state().session.response.word_wrap);
    let wrapped_rect = h.get_by_label(&row_label).rect();
    assert!(
        wrapped_rect.height() > unwrapped_rect.height() * 2.0,
        "wrapped JSON row should expand vertically across multiple lines: before={unwrapped_rect:?}, after={wrapped_rect:?}"
    );
    assert!(
        wrapped_rect.max.x <= 1000.0,
        "wrapped JSON row should fit inside the window width: {wrapped_rect:?}"
    );

    // Raw body mode also respects Word wrap and fits within the panel width.
    click_response_action(&mut h, "Raw body");
    let raw_wrapped = h.get_by_label(&payload).rect();
    assert!(
        raw_wrapped.height() > 40.0 && raw_wrapped.max.x <= 1000.0,
        "wrapped raw body should wrap vertically inside the panel: {raw_wrapped:?}"
    );

    // Disabling Word wrap restores single-line JSON rows.
    click_response_action(&mut h, "Raw body");
    click_response_action(&mut h, "Word wrap");
    assert!(!h.state().session.response.word_wrap);
    let restored_rect = h.get_by_label(&row_label).rect();
    assert!(
        restored_rect.height() <= 22.0,
        "disabling word wrap should restore single-line height: {restored_rect:?}"
    );
}

#[test]
fn pre_send_error_preserves_same_request_response_and_rerun_keeps_tab_and_raw() {
    let server1 = TestServer::start(200, "application/json", r#"{"ok":1}"#).unwrap();
    let server2 = TestServer::start(200, "application/json", r#"{"ok":2}"#).unwrap();
    let dir = workspace(&[(
        "api.http",
        &format!(
            "### Ok1\nGET {}/ok1\n\n### Bad\nGET {{{{missing}}}}/bad\n\n### Ok2\nGET {}/ok2\n",
            server1.url, server2.url
        ),
    )]);
    let mut h = harness(dir.path());

    // Send Ok1, enable Raw body, and switch to Headers tab.
    click(&mut h, "api.http");
    click(&mut h, "Ok1");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server1.received();

    click_response_action(&mut h, "Raw body");
    assert!(h.state().session.response.raw);
    click(&mut h, "Headers");
    assert_eq!(
        h.state().session.response.tab,
        reqdeck_core::response::ResponseTab::Headers
    );

    // Moving to another request shows that request's own (still empty) panel.
    click(&mut h, "Bad");
    assert!(h.state().session.response.response.is_none());
    assert!(h.state().session.response.error.is_none());

    // A local pre-send error is shown for the request it belongs to.
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(4);
    assert!(h.state().session.response.response.is_none());
    assert!(h.state().session.response.error.is_some());

    // Returning to Ok1 restores its response; view preferences reset with the swap.
    click(&mut h, "Ok1");
    assert!(h.state().session.response.response.is_some());
    assert!(h.state().session.response.error.is_none());

    click_response_action(&mut h, "Raw body");
    click(&mut h, "Headers");

    // Re-running the same request preserves Headers tab and Raw body preference!
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    assert_eq!(
        h.state().session.response.tab,
        reqdeck_core::response::ResponseTab::Headers
    );
    assert!(h.state().session.response.raw);

    // Ok2 has never been sent, so it starts empty and receives its own response.
    click(&mut h, "Ok2");
    assert!(h.state().session.response.response.is_none());
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server2.received();
    assert!(h.state().session.response.response.is_some());
}

#[test]
fn response_panel_restores_each_request_response_and_starts_empty_after_restart() {
    let server_a = TestServer::start(200, "application/json", r#"{"from":"a"}"#).unwrap();
    let server_b = TestServer::start(200, "application/json", r#"{"from":"b"}"#).unwrap();
    let dir = workspace(&[
        (
            "api.http",
            &format!(
                "### A\nGET {}/a\n\n### B\nGET {}/b\n",
                server_a.url, server_b.url
            ),
        ),
        (
            "other.http",
            &format!("### Other\nGET {}/other\n", server_a.url),
        ),
    ]);
    let mut h = harness(dir.path());

    click(&mut h, "api.http");
    click(&mut h, "A");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server_a.received();
    let response_a = h
        .state()
        .session
        .response
        .response
        .as_ref()
        .unwrap()
        .url
        .clone();
    assert!(response_a.ends_with("/a"));

    // Navigate to request B: the panel follows the active request and starts empty.
    click(&mut h, "B");
    assert!(h.state().session.response.response.is_none());
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server_b.received();
    let response_b = h
        .state()
        .session
        .response
        .response
        .as_ref()
        .unwrap()
        .url
        .clone();
    assert!(response_b.ends_with("/b"));

    // Back to request A: its own response is still there.
    click(&mut h, "A");
    assert_eq!(
        h.state().session.response.response.as_ref().unwrap().url,
        response_a
    );

    // Switching files caches too: other.http has no response yet, api.http keeps its own.
    click(&mut h, "other.http");
    assert!(h.state().session.response.response.is_none());
    click(&mut h, "api.http");
    assert_eq!(
        h.state().session.response.response.as_ref().unwrap().url,
        response_a
    );
    click(&mut h, "B");
    assert_eq!(
        h.state().session.response.response.as_ref().unwrap().url,
        response_b
    );

    // A brand new session (restart) starts with an empty panel.
    drop(h);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");
    click(&mut h, "A");
    assert!(h.state().session.response.response.is_none());
}

#[test]
fn response_of_a_request_left_mid_flight_is_kept_for_when_you_come_back() {
    // A deliberately slow loopback server so the request is still pending when the
    // user navigates to another request.
    let (slow_url, server) = slow_server(
        Duration::from_millis(400),
        "application/json",
        r#"{"slow":true}"#,
    );

    let dir = workspace(&[(
        "api.http",
        &format!("### Slow\nGET {slow_url}/slow\n\n### Other\nGET https://api.test/other\n"),
    )]);
    let mut h = harness(dir.path());

    click(&mut h, "api.http");
    click(&mut h, "Slow");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    assert!(
        h.state().session.http_worker.is_some(),
        "request should be in flight"
    );

    // Navigate to another request while the slow one is still pending.
    click(&mut h, "Other");
    assert!(h.state().session.response.response.is_none());

    wait_for_response(&mut h);
    server.join().unwrap();
    assert!(
        h.state().session.response.response.is_none(),
        "the finished response belongs to the request the user left"
    );

    // Coming back to the slow request shows the response that arrived meanwhile.
    click(&mut h, "Slow");
    let response = h
        .state()
        .session
        .response
        .response
        .as_ref()
        .expect("cached response for the slow request");
    assert!(response.url.ends_with("/slow"));
    assert_eq!(response.body, br#"{"slow":true}"#);
}

#[test]
fn revisiting_an_in_flight_request_keeps_other_cached_responses() {
    let (slow_url, server) = slow_server(Duration::from_millis(500), "text/plain", "slow-ok");
    let fast = TestServer::start(200, "text/plain", "fast-ok").unwrap();
    let dir = workspace(&[(
        "api.http",
        &format!(
            "### A\nGET {slow_url}/slow\n\n### B\nGET {}/fast\n",
            fast.url
        ),
    )]);
    let mut h = harness(dir.path());

    // B completes first; its response is displayed (and owned by the panel).
    click(&mut h, "api.http");
    click(&mut h, "B");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = fast.received();
    assert!(h.state().session.response.response.is_some());

    // Moving to A caches B's response; then start the slow request.
    click(&mut h, "A");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    assert!(
        h.state().session.http_worker.is_some(),
        "request should be in flight"
    );

    // Visit B (which lifts its cached response into the panel) while A is pending,
    // then come back to A: B's response must still be cached afterwards.
    click(&mut h, "B");
    assert!(h.state().session.response.response.is_some());
    click(&mut h, "A");
    assert!(h.state().session.response.pending);
    click(&mut h, "B");
    let response = h
        .state()
        .session
        .response
        .response
        .as_ref()
        .expect("B keeps its cached response after visiting the in-flight request");
    assert!(response.url.ends_with("/fast"));

    wait_for_response(&mut h);
    server.join().unwrap();
}

#[test]
fn environment_switch_during_an_in_flight_request_leaves_the_panel_idle() {
    let (slow_url, server) = slow_server(Duration::from_millis(400), "text/plain", "slow-ok");
    let dir = workspace(&[
        ("api.http", &format!("### Slow\nGET {slow_url}/slow\n")),
        ("env/dev.env", "baseUrl=https://dev.test\n"),
        ("env/prod.env", "baseUrl=https://prod.test\n"),
    ]);
    let mut h = harness(dir.path());

    click(&mut h, "api.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    assert!(
        h.state().session.http_worker.is_some(),
        "request should be in flight"
    );

    // Switching environment discards the in-flight response. The panel must not keep
    // showing a pending request that will never receive its response.
    click(&mut h, "Environment");
    click(&mut h, "dev");
    wait_for_response(&mut h);
    server.join().unwrap();
    h.run_steps(3);
    assert!(
        !h.state().session.response.pending,
        "panel must not stay pending"
    );
    assert!(h.state().session.response.response.is_none());
    assert!(h.state().session.response.error.is_none());
}

#[test]
fn sending_a_card_keeps_the_previous_cards_response() {
    let server_a = TestServer::start(200, "text/plain", "a-ok").unwrap();
    let server_b = TestServer::start(200, "text/plain", "b-ok").unwrap();
    let dir = workspace(&[(
        "api.http",
        &format!(
            "### A\nGET {}/a\n\n### B\nGET {}/b\n",
            server_a.url, server_b.url
        ),
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");
    click(&mut h, "A");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server_a.received();
    assert!(h.state().session.response.response.is_some());

    // Send B from its own card button while A's response is displayed.
    let mut send_buttons: Vec<_> = h.get_all_by_label("Send").collect();
    send_buttons.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    assert_eq!(send_buttons.len(), 2, "2 card Send buttons");
    send_buttons[1].click();
    h.run_steps(2);
    wait_for_response(&mut h);
    assert_eq!(server_b.received().path, "/b");

    // A's response was cached before the panel switched to B and is still there.
    click(&mut h, "A");
    let response = h
        .state()
        .session
        .response
        .response
        .as_ref()
        .expect("card A keeps its response");
    assert!(response.url.ends_with("/a"));
}

#[test]
fn pre_send_error_is_shown_on_the_request_it_belongs_to() {
    let server = TestServer::start(200, "text/plain", "a-ok").unwrap();
    let dir = workspace(&[(
        "api.http",
        &format!(
            "### A\nGET {}/a\n\n### Broken\nGET {{{{missing}}}}/b\n",
            server.url
        ),
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");
    click(&mut h, "A");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server.received();
    assert!(h.state().session.response.response.is_some());

    // Sending the still-collapsed broken card from its inline button must report the
    // error for that card, not attach it to A's displayed response.
    let mut send_buttons: Vec<_> = h.get_all_by_label("Send").collect();
    send_buttons.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    send_buttons[1].click();
    h.run_steps(4);
    assert!(h.state().session.response.response.is_none());
    assert!(h.state().session.response.error.is_some());

    // A's response is cached and error-free when returning to it.
    click(&mut h, "A");
    assert!(h.state().session.response.error.is_none());
    assert!(h.state().session.response.response.is_some());
}

#[test]
fn response_panel_cache_is_cleared_when_the_environment_changes() {
    let server = TestServer::start(200, "application/json", r#"{"ok":1}"#).unwrap();
    let dir = workspace(&[
        ("api.http", &format!("### Api\nGET {}/api\n", server.url)),
        ("env/dev.env", "baseUrl=https://dev.test\n"),
        ("env/prod.env", "baseUrl=https://prod.test\n"),
    ]);
    let mut h = harness(dir.path());

    click(&mut h, "api.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server.received();
    assert!(h.state().session.response.response.is_some());

    click(&mut h, "Environment");
    click(&mut h, "dev");
    assert!(
        h.state().session.response.response.is_none(),
        "switching environment must drop cached panel responses"
    );
}

#[test]
fn response_body_and_headers_filters_are_independent() {
    let payload = r#"{"user":"Ada","tag":"egui"}"#;
    let server = TestServer::start(200, "application/json", payload).unwrap();
    let dir = workspace(&[("api.http", &format!("### Api\nGET {}/api\n", server.url))]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server.received();

    // Filter Body by "egui".
    click(&mut h, "Filter response");
    h.event(egui::Event::Text("egui".into()));
    h.run_steps(3);
    assert_eq!(h.state().session.response.body_filter_query, "egui");
    assert!(h.query_by_label("\"tag\": \"egui\"").is_some());
    assert!(h.query_by_label("\"user\": \"Ada\",").is_none());

    // Switch to Headers tab: Body filter must NOT apply to headers!
    click(&mut h, "Headers");
    assert!(h.state().session.response.headers_filter_query.is_empty());
    assert!(h.query_by_label("content-type").is_some());
    assert!(h.query_by_label("x-test").is_some());

    // Filter Headers by "x-test" -> only x-test shows, while Body filter stays "egui".
    click(&mut h, "Filter response");
    h.event(egui::Event::Text("x-test".into()));
    h.run_steps(3);
    assert_eq!(h.state().session.response.headers_filter_query, "x-test");
    assert!(h.query_by_label("x-test").is_some());
    assert!(h.query_by_label("content-type").is_none());

    // Switch back to Body: Body's "egui" filter is still active.
    click(&mut h, "Body");
    assert_eq!(h.state().session.response.body_filter_query, "egui");
    assert!(h.query_by_label("\"tag\": \"egui\"").is_some());
    assert!(h.query_by_label("\"user\": \"Ada\",").is_none());
}

#[test]
fn response_pretty_mode_allows_selecting_and_copying_text() {
    let payload = r#"{"user":{"name":"Ada","role":"admin"}}"#;
    let server = TestServer::start(200, "application/json", payload).unwrap();
    let dir = workspace(&[(
        "profile.http",
        &format!("### Profile\nGET {}/profile\n", server.url),
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "profile.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server.received();

    // Drag across `"user": {` down to `"role": "admin"` to select multiple lines.
    let user_rect = h.get_by_label("\"user\": {").rect();
    let role_rect = h.get_by_label("\"role\": \"admin\"").rect();
    let start_pos = egui::pos2(user_rect.left() + 60.0, user_rect.center().y);
    let end_pos = egui::pos2(role_rect.right(), role_rect.center().y);

    h.input_mut()
        .events
        .push(egui::Event::PointerMoved(start_pos));
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: start_pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(1);
    h.input_mut()
        .events
        .push(egui::Event::PointerMoved(end_pos));
    h.run_steps(1);
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: end_pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(2);

    // Dragging across `"user": {` must select text without collapsing the object.
    assert!(h.query_by_label("\"name\": \"Ada\",").is_some());
    assert!(h.state().session.response.has_json_selection());

    // Pressing Copy copies the selected text.
    h.input_mut().events.push(egui::Event::Copy);
    h.run_steps(1);
    let copied_text = h
        .output()
        .platform_output
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        });
    assert!(
        copied_text.as_deref().is_some_and(|t| {
            t.contains("\"user\": {")
                && t.contains("\"name\": \"Ada\",")
                && t.contains("\"role\": \"admin\"")
        }),
        "expected multi-line JSON selection to be copied, got: {copied_text:?}"
    );

    // Escape clears the selection.
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(!h.state().session.response.has_json_selection());
}

#[test]
fn response_panel_renders_xml_with_highlighting_folding_and_raw_toggle() {
    let payload = "<root><user id=\"1\"><name>Ada</name></user><tags><tag>rust</tag></tags></root>";
    let server = TestServer::start(200, "text/xml", payload).unwrap();
    let dir = workspace(&[(
        "catalog.http",
        &format!("### Catalog\nGET {}/catalog\n", server.url),
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "catalog.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server.received();

    // Detected format pill and pretty-printed, indented markup.
    assert!(h.query_by_label("XML").is_some());
    assert!(h.query_by_label("<root>").is_some());
    assert!(h.query_by_label("<user id=\"1\">").is_some());
    assert!(h.query_by_label("<name>Ada</name>").is_some());
    assert!(h.query_by_label("</root>").is_some());

    // Folding a nested element hides its interior and shows a line-count badge.
    click(&mut h, "Fold line 2");
    assert!(h.query_by_label("<name>Ada</name>").is_none());
    assert!(h.query_by_label("</user>").is_none());
    assert!(h.query_by_label("<tags>").is_some());
    assert!(h.query_by_label("Fold line 2").is_some());
    click(&mut h, "Fold line 2");
    assert!(h.query_by_label("<name>Ada</name>").is_some());

    // Collapse/expand all keeps the top-level element visible.
    click_response_action(&mut h, "Collapse markup");
    assert!(h.query_by_label("<root>").is_some());
    assert!(h.query_by_label("<user id=\"1\">").is_none());
    click_response_action(&mut h, "Expand markup");
    assert!(h.query_by_label("<name>Ada</name>").is_some());

    // The raw toggle shows the exact received text without fold controls.
    click_response_action(&mut h, "Raw body");
    assert!(h.state().session.response.raw);
    assert!(h.query_by_label(payload).is_some());
    assert!(h.query_by_label("Collapse markup").is_none());
    click_response_action(&mut h, "Raw body");
    assert!(h.query_by_label("<root>").is_some());
}

#[test]
fn response_panel_renders_csv_as_a_table_with_headers_and_raw_toggle() {
    let payload = "id,name,note\n1,Ada,\"says \"\"hi\"\"\"\n2,Grace,ops\n";
    let server = TestServer::start(200, "text/csv", payload).unwrap();
    let dir = workspace(&[(
        "people.http",
        &format!("### People\nGET {}/people\n", server.url),
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "people.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server.received();

    assert!(h.query_by_label("CSV").is_some());
    // Header row from the first record plus row numbers and cells.
    assert!(h.query_by_label("id").is_some());
    assert!(h.query_by_label("name").is_some());
    assert!(h.query_by_label("note").is_some());
    assert!(h.query_by_label("Ada").is_some());
    assert!(h.query_by_label("says \"hi\"").is_some());
    assert!(h.query_by_label("Grace").is_some());
    // Row numbers and id cells share the same text, so both must be present.
    assert!(h.query_all_by_label("1").count() >= 2);
    assert!(h.query_all_by_label("2").count() >= 2);

    // The raw toggle shows the exact received CSV text, one label per line.
    click_response_action(&mut h, "Raw body");
    assert!(h.state().session.response.raw);
    assert!(h.query_by_label("id,name,note").is_some());
    assert!(h.query_by_label("1,Ada,\"says \"\"hi\"\"\"").is_some());
    click_response_action(&mut h, "Raw body");
    assert!(h.query_by_label("Ada").is_some());
}

#[test]
fn response_panel_renders_server_sent_events_as_a_list() {
    let payload = concat!(
        ": keep-alive\n",
        "event: update\n",
        "id: 42\n",
        "retry: 1500\n",
        "data: {\"value\": 1}\n",
        "\n",
        "data: plain text\n",
        "\n",
    );
    let server = TestServer::start(200, "text/event-stream", payload).unwrap();
    let dir = workspace(&[(
        "stream.http",
        &format!("### Stream\nGET {}/stream\n", server.url),
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "stream.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server.received();

    assert!(h.query_by_label("SSE").is_some());
    assert!(h.query_by_label("2 events").is_some());
    // Event metadata pills, the keep-alive comment, and both payloads.
    assert!(h.query_by_label("update").is_some());
    assert!(h.query_by_label("message").is_some());
    assert!(h.query_by_label("id 42").is_some());
    assert!(h.query_by_label("retry 1500 ms").is_some());
    assert!(h.query_by_label(": keep-alive").is_some());
    assert!(h.query_by_label("{\"value\": 1}").is_some());
    assert!(h.query_by_label("plain text").is_some());

    // The raw toggle shows the exact event-stream text.
    click_response_action(&mut h, "Raw body");
    assert!(h.query_by_label("event: update").is_some());
    click_response_action(&mut h, "Raw body");
    assert!(h.query_by_label("2 events").is_some());
}

#[test]
fn response_panel_previews_png_and_svg_images_and_falls_back_to_hex() {
    // 1x1 red PNG encoded at test time.
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        1,
        1,
        image::Rgba([255, 0, 0, 255]),
    ))
    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
    .unwrap();
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="#ff0000"/></svg>"##;

    let png_server = TestServer::start_bytes(200, "image/png", png.clone()).unwrap();
    let svg_server = TestServer::start(200, "image/svg+xml", svg).unwrap();
    let dir = workspace(&[
        (
            "logo.http",
            &format!("### Logo\nGET {}/logo.png\n", png_server.url),
        ),
        (
            "vector.http",
            &format!("### Vector\nGET {}/vector.svg\n", svg_server.url),
        ),
    ]);
    let mut h = harness(dir.path());

    click(&mut h, "logo.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = png_server.received();

    // Format pill plus the decoded size pill, and the Fit / 1:1 toggle.
    assert!(h.query_by_label("PNG").is_some());
    assert!(h.query_by_label("PNG · 1×1").is_some());
    assert!(h.query_by_label("Fit").is_some());
    assert!(h.query_by_label("1:1").is_some());

    // Raw view shows the hex preview of the binary body.
    click_response_action(&mut h, "Raw body");
    assert!(h.state().session.response.raw);
    assert!(
        h.query_by_label("Binary/non-UTF-8 body · hex preview (first 4096 bytes)")
            .is_some()
    );
    click_response_action(&mut h, "Raw body");
    assert!(h.query_by_label("PNG · 1×1").is_some());

    click(&mut h, "vector.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = svg_server.received();

    // SVG bodies are rasterized for preview and remain readable as source in raw view.
    assert!(h.query_by_label("SVG").is_some());
    assert!(h.query_by_label("SVG · 40×20").is_some());
    click_response_action(&mut h, "Raw body");
    assert!(h.query_by_label(svg).is_some());
}

#[test]
fn response_filters_apply_to_markup_tables_and_events() {
    let xml = "<root><user><name>Ada</name></user><user><name>Grace</name></user></root>";
    let csv = "id,name\n1,Ada\n2,Grace\n";
    let sse = "event: update\ndata: alpha\n\ndata: beta\n\n";

    let xml_server = TestServer::start(200, "text/xml", xml).unwrap();
    let csv_server = TestServer::start(200, "text/csv", csv).unwrap();
    let sse_server = TestServer::start(200, "text/event-stream", sse).unwrap();
    let dir = workspace(&[
        (
            "catalog.http",
            &format!("### Catalog\nGET {}/catalog\n", xml_server.url),
        ),
        (
            "people.http",
            &format!("### People\nGET {}/people\n", csv_server.url),
        ),
        (
            "stream.http",
            &format!("### Stream\nGET {}/stream\n", sse_server.url),
        ),
    ]);
    let mut h = harness(dir.path());

    // Markup: filtering shows only matching lines and ignores folding.
    click(&mut h, "catalog.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = xml_server.received();
    click(&mut h, "Filter response");
    h.event(egui::Event::Text("grace".into()));
    h.run_steps(3);
    assert!(h.query_by_label("<name>Grace</name>").is_some());
    assert!(h.query_by_label("<name>Ada</name>").is_none());
    assert!(h.query_by_label("1 match").is_some());

    // Table: only rows with a matching cell stay visible, keeping original row numbers.
    click(&mut h, "people.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = csv_server.received();
    click(&mut h, "Filter response");
    h.event(egui::Event::Text("grace".into()));
    h.run_steps(3);
    assert!(h.query_by_label("Grace").is_some());
    assert!(h.query_by_label("Ada").is_none());
    assert!(h.query_by_label("1 match").is_some());

    // Events: only events whose fields match stay visible.
    click(&mut h, "stream.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = sse_server.received();
    click(&mut h, "Filter response");
    h.event(egui::Event::Text("beta".into()));
    h.run_steps(3);
    assert!(h.query_by_label("1 event").is_some());
    assert!(h.query_by_label("beta").is_some());
    assert!(h.query_by_label("alpha").is_none());

    // Escape closes the filter bar and restores every event.
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("2 events").is_some());
    assert!(h.query_by_label("alpha").is_some());
}

#[test]
fn response_panel_renders_yaml_as_a_tree_and_highlights_unparseable_bodies() {
    let yaml = "user:\n  name: Ada\n  tags:\n    - admin\n    - ops\n";
    let broken = "<root><user></root>";
    let yaml_server = TestServer::start(200, "application/yaml", yaml).unwrap();
    let xml_server = TestServer::start(200, "text/xml", broken).unwrap();
    let dir = workspace(&[
        (
            "profile.http",
            &format!("### Profile\nGET {}/profile\n", yaml_server.url),
        ),
        (
            "broken.http",
            &format!("### Broken\nGET {}/broken\n", xml_server.url),
        ),
    ]);
    let mut h = harness(dir.path());

    // YAML reuses the foldable tree with JSONPath copy.
    click(&mut h, "profile.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = yaml_server.received();
    assert!(h.query_by_label("YAML").is_some());
    assert!(h.query_by_label("\"user\": {").is_some());
    assert!(h.query_by_label("\"name\": \"Ada\",").is_some());
    assert!(h.query_by_label("\"admin\",").is_some());
    click(&mut h, "\"user\": {");
    assert!(h.query_by_label("\"user\": { … 2 keys }").is_some());
    assert!(h.query_by_label("\"name\": \"Ada\",").is_none());
    click_response_action(&mut h, "Expand JSON");
    assert!(h.query_by_label("\"name\": \"Ada\",").is_some());

    // Malformed XML keeps its exact text with syntax highlighting instead of a tree.
    click(&mut h, "broken.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = xml_server.received();
    assert!(h.query_by_label("XML").is_some());
    assert!(h.query_by_label(broken).is_some());
    assert!(h.query_by_label("Collapse markup").is_none());
}

#[test]
fn sse_word_wrap_recomputes_event_heights_and_yaml_response_refs_chain_end_to_end() {
    let long_payload = format!("data: {}\n\ndata: tail\n\n", "word ".repeat(120));
    let sse_server = TestServer::start(200, "text/event-stream", &long_payload).unwrap();
    let yaml_server = TestServer::start(200, "application/yaml", "user:\n  id: ada-42\n").unwrap();
    let echo_server = TestServer::start(200, "text/plain", "ok").unwrap();
    let dir = workspace(&[
        (
            "stream.http",
            &format!("### Stream\nGET {}/stream\n", sse_server.url),
        ),
        (
            "profile.http",
            &format!(
                "### Profile\n# @name profile\nGET {}/profile\n",
                yaml_server.url
            ),
        ),
        (
            "use_yaml.http",
            &format!(
                "### Use YAML ref\nGET {}/users/{{{{profile.http#profile.response.body.$.user.id}}}}\n",
                echo_server.url
            ),
        ),
    ]);
    let mut h = harness(dir.path());

    // Unwrapped SSE keeps single-line event height; enabling word wrap grows the measured height.
    click(&mut h, "stream.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = sse_server.received();
    let (unwrapped_first_h, unwrapped_total) = h
        .state()
        .session
        .response
        .events_heights()
        .as_ref()
        .and_then(|cache| Some((*cache.prefix_y.get(1)?, *cache.prefix_y.last()?)))
        .expect("measured unwrapped sse heights");
    // Ensure VirtualizedList does not inject extra vertical item spacing between SSE events.
    let event_step_y = h.get_by_label("#2").rect().min.y - h.get_by_label("#1").rect().min.y;
    assert!(
        (event_step_y - unwrapped_first_h).abs() < 0.5,
        "expected SSE event step ({event_step_y}) to match prefix_y[1] ({unwrapped_first_h})"
    );
    click_response_action(&mut h, "Word wrap");
    h.run_steps(2);
    let wrapped_total = h
        .state()
        .session
        .response
        .events_heights()
        .as_ref()
        .and_then(|cache| cache.prefix_y.last().copied())
        .expect("measured wrapped sse heights");
    assert!(
        wrapped_total > unwrapped_total + 20.0,
        "expected wrapped SSE height ({wrapped_total}) > unwrapped ({unwrapped_total})"
    );

    // Named YAML request resolves `response.body.$.user.id` in a downstream request.
    click(&mut h, "profile.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = yaml_server.received();

    click(&mut h, "use_yaml.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let captured = echo_server.received();
    assert_eq!(captured.method, "GET");
    assert_eq!(captured.path, "/users/ada-42");
}

#[test]
fn multiline_xml_tags_fold_aligned_lines_and_multiline_csv_cells_stay_single_line() {
    let xml = "<root><item\n  id=\"1\"><name>Ada</name></item><tail><x>1</x></tail></root>";
    let csv = "id,note\n1,\"first\nsecond\"\n2,plain\n";
    let xml_server = TestServer::start(200, "text/xml", xml).unwrap();
    let csv_server = TestServer::start(200, "text/csv", csv).unwrap();
    let dir = workspace(&[
        (
            "items.http",
            &format!("### Items\nGET {}/items\n", xml_server.url),
        ),
        (
            "notes.http",
            &format!("### Notes\nGET {}/notes\n", csv_server.url),
        ),
    ]);
    let mut h = harness(dir.path());

    click(&mut h, "items.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = xml_server.received();
    assert!(h.query_by_label("<tail>").is_some());
    assert!(h.query_by_label("<x>1</x>").is_some());
    // `<tail>` starts on line 6 (after 2-line `<item\n  id="1">`, `<name>`, and `</item>`).
    click(&mut h, "Fold line 6");
    assert!(h.query_by_label("<x>1</x>").is_none());
    assert!(h.query_by_label("<name>Ada</name>").is_some());

    click(&mut h, "notes.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = csv_server.received();
    assert!(h.query_by_label("first↵second").is_some());
    assert!(h.query_by_label("plain").is_some());
}

#[test]
fn switching_environment_cancels_in_flight_worker_and_allows_immediate_resend() {
    let (slow_url, slow_thread) = slow_server(Duration::from_millis(600), "text/plain", "slow");
    let fast_server = TestServer::start(200, "text/plain", "fast-prod").unwrap();
    let dir = workspace(&[
        ("api.http", "### Call\nGET {{base}}/ping\n"),
        ("env/dev.env", &format!("base={slow_url}\n")),
        ("env/prod.env", &format!("base={}\n", fast_server.url)),
    ]);
    let mut h = harness(dir.path());

    click(&mut h, "Environment");
    click(&mut h, "dev");
    click(&mut h, "api.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    assert!(h.state().session.http_worker.is_some());
    let cancel_flag = Arc::clone(&h.state().session.http_worker.as_ref().unwrap().cancel);

    // Switching environment cancels & detaches the in-flight worker immediately.
    click(&mut h, "Environment");
    click(&mut h, "prod");
    assert!(cancel_flag.load(Ordering::Relaxed));
    assert!(h.state().session.http_worker.is_none());
    assert!(h.state().session.sending_block.is_none());

    // Sending on the new environment succeeds right away without waiting for the slow server.
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = fast_server.received();
    assert_eq!(h.state().session.response.body_text, "fast-prod");
    slow_thread.join().unwrap();
}

#[test]
fn deleting_selected_env_file_resets_response_panel_cache() {
    let server = TestServer::start(200, "text/plain", "dev-body").unwrap();
    let dir = workspace(&[
        ("api.http", "### Call\nGET {{base}}/ping\n"),
        ("env/dev.env", &format!("base={}\n", server.url)),
    ]);
    let mut h = harness(dir.path());

    click(&mut h, "Environment");
    click(&mut h, "dev");
    click(&mut h, "api.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server.received();
    assert_eq!(h.state().session.response.body_text, "dev-body");

    // Delete `env/dev.env` via explorer context menu -> clears selected_environment and resets panel.
    h.get_by_label("dev.env").click_secondary();
    h.run_steps(2);
    click(&mut h, "Delete…");
    click(&mut h, "Delete permanently");
    h.run_steps(3);

    assert!(h.state().workspace.selected_environment().is_none());
    assert!(h.state().session.response.response.is_none());
    assert!(h.state().session.response.body_text.is_empty());
}

#[test]
fn clear_all_session_while_sending_cancels_in_flight_request() {
    let fast_server =
        TestServer::start(200, "application/json", r#"{"access_token":"tok-1"}"#).unwrap();
    let (slow_url, slow_thread) = slow_server(
        Duration::from_millis(600),
        "application/json",
        r#"{"access_token":"tok-2"}"#,
    );
    let dir = workspace(&[
        (
            "fast.http",
            &format!("### Login\n# @name auth\nGET {}/login\n", fast_server.url),
        ),
        (
            "slow.http",
            &format!("### Slow\n# @name slowAuth\nGET {slow_url}/slow\n"),
        ),
    ]);
    let mut h = harness(dir.path());

    // Populate session cache with a completed @name request so the Session popover is visible.
    click(&mut h, "fast.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = fast_server.received();
    assert_eq!(h.state().workspace.cached_responses().len(), 1);

    // Start a slow in-flight request on slow.http.
    click(&mut h, "slow.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    assert!(h.state().session.http_worker.is_some());
    let cancel_flag = Arc::clone(&h.state().session.http_worker.as_ref().unwrap().cancel);

    // Clear all session state while the request is in flight: must cancel and detach the worker.
    click(&mut h, "Session (1)");
    click(&mut h, "Clear all");
    assert!(cancel_flag.load(Ordering::Relaxed));
    assert!(h.state().session.http_worker.is_none());
    assert!(h.state().session.sending_block.is_none());
    assert!(h.state().workspace.cached_responses().is_empty());
    assert!(h.state().status.contains("in-flight request cancelled"));

    slow_thread.join().unwrap();
    h.run_steps(4);
    assert!(h.state().workspace.cached_responses().is_empty());
    assert!(h.state().session.response.response.is_none());
}

#[test]
fn narrow_vertical_split_response_header_and_sub_toolbar_never_overlap() {
    let server = TestServer::start(
        200,
        "application/json",
        r#"{"access_token":"tok-123","expires_in":3600,"nested":{"ok":true}}"#,
    )
    .unwrap();
    let dir = workspace(&[
        (
            "auth/get-token.http",
            &format!(
                "### Get token\n# @name get_token\nPOST {}/oauth/token\n",
                server.url
            ),
        ),
        (
            "auth/get-token.http.js",
            "afterEach((res) => { test('ok', () => { expect(res.status).toBe(200); }); });\n",
        ),
    ]);

    // Compact 760x700 window with sidebar open forces a narrow (~330 px) vertical-split
    // response pane where both header `Cached as @get_token` compaction and sub-toolbar
    // two-row wrapping must trigger cleanly.
    let root = dir.path().to_path_buf();
    let mut h = Harness::builder()
        .with_size([760.0, 700.0])
        .with_max_steps(60)
        .build_eframe(move |cc| {
            let mut app = ReqDeckApp::new(Some(root));
            app.init_context(&cc.egui_ctx);
            app
        });
    h.run_steps(3);
    let ws_root = h.state().workspace.root().unwrap().to_path_buf();
    h.state_mut().state.trust_workspace(&ws_root);

    click(&mut h, "get-token.http");
    click(&mut h, "Vertical");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server.received();

    // 1. Unified response header: wraps cleanly onto two rows (status + action icons below tabs)
    //    with zero 2D overlap and all items within the 760 px window, and the Request context strip
    //    compacts `Cached as @get_token` cleanly below.
    let status_rect = h.get_by_label("200 OK").rect();
    let cached_rect = h.get_by_label("Cached as @get_token").rect();
    let horiz_rect = h.get_by_label("Horizontal").rect();
    let vert_rect = h.get_by_label("Vertical").rect();
    let more_rect = h.get_by_label("Response actions").rect();
    let scripts_tab_rect = h
        .get_all_by_label("Scripts")
        .map(|node| node.rect())
        .max_by(|a, b| a.min.y.total_cmp(&b.min.y))
        .expect("response Scripts tab");
    let body_rect = h.get_by_label("Body").rect();
    let copy_rect = h.get_by_label("Copy").rect();
    let left_rects = [
        ("Body", body_rect),
        ("Headers", h.get_by_label("Headers").rect()),
        ("Scripts", scripts_tab_rect),
        ("1 passed", h.get_by_label("1 passed").rect()),
        ("JSON", h.get_by_label("JSON").rect()),
    ];
    let right_rects = [
        ("200 OK", status_rect),
        ("Filter response", h.get_by_label("Filter response").rect()),
        ("Copy", copy_rect),
        ("Horizontal", horiz_rect),
        ("Vertical", vert_rect),
        ("Response actions", more_rect),
    ];
    assert!(
        status_rect.max.x <= copy_rect.min.x
            && horiz_rect.max.x <= vert_rect.min.x
            && vert_rect.max.x <= more_rect.min.x
            && more_rect.max.x <= 760.0
            && cached_rect.max.x <= 760.0
            && cached_rect.min.y >= copy_rect.max.y,
        "Response header and context strip must stay non-overlapping inside window: status={status_rect:?}, copy={copy_rect:?}, horiz={horiz_rect:?}, vert={vert_rect:?}, more={more_rect:?}, cached={cached_rect:?}"
    );
    assert!(
        copy_rect.min.y >= body_rect.max.y,
        "Narrow unified response header must wrap right controls onto Row 2: body={body_rect:?}, copy={copy_rect:?}"
    );
    for (left_name, l) in &left_rects {
        assert!(
            l.max.x <= 760.0,
            "Response header `{left_name}` must fit inside window: {l:?}"
        );
        for (right_name, r) in &right_rects {
            assert!(
                r.max.x <= 760.0 && !l.intersects(*r),
                "Response header `{left_name}` ({l:?}) must not overlap `{right_name}` ({r:?})"
            );
        }
    }
}
