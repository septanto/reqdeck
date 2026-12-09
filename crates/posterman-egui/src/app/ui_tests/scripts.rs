use super::*;

#[test]
fn script_trust_dialog_cancel_preserves_response_and_send_without_scripts_works() {
    let server1 = TestServer::start(200, "application/json", r#"{"step":1}"#).unwrap();
    let server2 = TestServer::start(200, "application/json", r#"{"step":2}"#).unwrap();
    let ws = workspace(&[
        (
            "plain.http",
            &format!("### Plain\nGET {}/plain\n", server1.url),
        ),
        (
            "scripted.http",
            &format!("### Scripted\nGET {}/s\n", server2.url),
        ),
        (
            "scripted.http.js",
            "posterman.script({ before(req) { req.setHeader('X-From-Script', 'yes'); } });\n",
        ),
    ]);
    let mut h = harness(ws.path());

    // 1. Sending a file WITHOUT a sidecar does not prompt for trust.
    click(&mut h, "plain.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server1.received();
    assert!(
        h.query_by_label("Trust scripts in this workspace?")
            .is_none()
    );
    assert_eq!(
        h.state().session.response.response.as_ref().unwrap().status,
        200
    );

    // 2. Sending scripted.http shows trust modal with sidecar name & View script.
    click(&mut h, "scripted.http");
    // Sidecar appears in both the Explorer tree and the 1-click editor header pill.
    assert_eq!(h.query_all_by_label("scripted.http.js").count(), 2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(3);
    assert!(
        h.query_by_label("Trust scripts in this workspace?")
            .is_some()
    );
    assert!(h.query_by_label("View script").is_some());

    // Send without scripts skips sidecar and hits server without X-From-Script header.
    click(&mut h, "Send without scripts");
    wait_for_response(&mut h);
    let received = server2.received();
    assert_eq!(received.header("x-from-script"), None);
    assert_eq!(
        h.state().session.response.response.as_ref().unwrap().status,
        200
    );

    // 3. Re-sending prompts again (still untrusted); Cancel preserves the existing response!
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(3);
    assert!(
        h.query_by_label("Trust scripts in this workspace?")
            .is_some()
    );
    click(&mut h, "Cancel");
    assert!(
        h.query_by_label("Trust scripts in this workspace?")
            .is_none()
    );
    assert_eq!(
        h.state().session.response.response.as_ref().unwrap().status,
        200,
        "Cancel must preserve the previous response"
    );

    // 4. Disabling the Scripts toggle bypasses even an invalid sidecar!
    fs::write(ws.path().join("scripted.http.js"), [0xff, 0xfe]).unwrap();
    let server3 = TestServer::start(200, "text/plain", "bypassed").unwrap();
    fs::write(
        ws.path().join("bypass.http"),
        format!("### Bypass\nGET {}/b\n", server3.url),
    )
    .unwrap();
    fs::write(ws.path().join("bypass.http.js"), [0xff, 0xfe]).unwrap();
    click(&mut h, "Refresh");
    click(&mut h, "bypass.http");
    // Toggle Scripts off via toolbar button.
    click(&mut h, "Scripts");
    assert!(!h.state().scripts_enabled);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server3.received();
    assert_eq!(
        h.state().session.response.response.as_ref().unwrap().status,
        200
    );
}

#[test]
fn script_trust_and_revocation_persist_across_restarts() {
    let server1 = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
    let server2 = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
    let ws = workspace(&[
        ("users.http", &format!("### Users\nGET {}/u\n", server1.url)),
        (
            "users.http.js",
            "posterman.script({ before(req) { req.setHeader('X-Trusted', '1'); } });\n",
        ),
    ]);
    let state_dir = tempfile::tempdir().unwrap();
    let state_path = state_dir.path().join("state.json");

    {
        let mut h = harness_with_state(Some(ws.path()), Some(&state_path));
        click(&mut h, "users.http");
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
        h.run_steps(3);
        click(&mut h, "Trust scripts");
        wait_for_response(&mut h);
        let received = server1.received();
        assert_eq!(received.header("x-trusted"), Some("1"));
    }

    // Restart with same state.json -> trusted without prompting!
    fs::write(
        ws.path().join("users.http"),
        format!("### Users\nGET {}/u2\n", server2.url),
    )
    .unwrap();
    {
        let mut h = harness_with_state(Some(ws.path()), Some(&state_path));
        click(&mut h, "users.http");
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
        h.run_steps(2);
        assert!(
            h.query_by_label("Trust scripts in this workspace?")
                .is_none()
        );
        wait_for_response(&mut h);
        let received = server2.received();
        assert_eq!(received.header("x-trusted"), Some("1"));

        // Revoke script trust via workspace dropdown menu.
        let root_label = h.state().workspace.root().unwrap().display().to_string();
        click(&mut h, &root_label);
        click(&mut h, "Revoke script trust");
        assert!(
            !h.state()
                .state
                .is_workspace_trusted(h.state().workspace.root().unwrap())
        );
    }

    // Restart again -> prompt reappears!
    {
        let mut h = harness_with_state(Some(ws.path()), Some(&state_path));
        click(&mut h, "users.http");
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
        h.run_steps(3);
        assert!(
            h.query_by_label("Trust scripts in this workspace?")
                .is_some()
        );
    }
}

#[test]
fn cancel_button_cancels_in_flight_script_and_allows_immediate_resend() {
    let server = TestServer::start(200, "text/plain", "fast").unwrap();
    let ws = workspace(&[
        ("slow.http", "### Slow\nGET http://127.0.0.1:1/never\n"),
        (
            "slow.http.js",
            "// @timeout 2000\nposterman.script({ before() { while (true) {} } });\n",
        ),
        ("fast.http", &format!("### Fast\nGET {}/ok\n", server.url)),
    ]);
    let mut h = harness(ws.path());
    let root = h.state().workspace.root().unwrap().to_path_buf();
    h.state_mut().state.trust_workspace(&root);

    click(&mut h, "slow.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().session.http_worker.is_some());
    let cancel_flag = Arc::clone(&h.state().session.http_worker.as_ref().unwrap().cancel);

    // Click Cancel (response pane or status bar) -> sets flag and clears worker immediately!
    let cancel_node = h
        .get_all_by_label("Cancel")
        .next()
        .expect("Cancel button should be visible while in flight");
    cancel_node.click();
    h.run_steps(3);
    assert!(cancel_flag.load(Ordering::Relaxed));
    assert!(h.state().session.http_worker.is_none());

    // Immediately sending another request works right away.
    click(&mut h, "fast.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server.received();
    assert_eq!(
        h.state().session.response.response.as_ref().unwrap().status,
        200
    );
}

#[test]
fn env_switch_mid_flight_prevents_script_overlay_from_leaking() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let server_thread = std::thread::spawn(move || {
        use std::io::{BufRead, BufReader, Write};
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
        }
        let _ = release_rx.recv_timeout(Duration::from_secs(5));
        let _ = stream.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 16\r\nConnection: close\r\n\r\n{\"tok\":\"leaked\"}",
        );
    });

    let ws = workspace(&[
        ("env/dev.env", "base=http://dev\n"),
        ("env/prod.env", "base=http://prod\n"),
        (
            "login.http",
            &format!("### Login\nGET http://{addr}/login\n"),
        ),
        (
            "login.http.js",
            "posterman.script({ after(req, res) { if (res) vars.set('token', res.json().tok); } });\n",
        ),
    ]);
    let mut h = harness(ws.path());
    let root = h.state().workspace.root().unwrap().to_path_buf();
    h.state_mut().state.trust_workspace(&root);

    click(&mut h, "Environment");
    click(&mut h, "dev");
    click(&mut h, "login.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().session.http_worker.is_some());

    // Switch environment while the request is in flight!
    click(&mut h, "Environment");
    click(&mut h, "prod");
    let _ = release_tx.send(());
    wait_for_response(&mut h);
    server_thread.join().unwrap();

    // Overlay write from the dev send must NOT leak into prod!
    assert!(h.state().workspace.script_vars().is_empty());
    assert!(h.query_by_label("Session (1)").is_none());
}

#[test]
fn script_error_jump_keeps_report_visible_and_ctrl_enter_in_sidecar_reruns_paired_request() {
    let server = TestServer::start(
        200,
        "application/json",
        r#"{"id":"u_9","token":"sec_1234"}"#,
    )
    .unwrap();
    let ws = workspace(&[
        (
            "users.http",
            &format!("### Get user\n# @name getUser\nGET {}/u\n", server.url),
        ),
        (
            "users.http.js",
            "posterman.script({\n  before() {\n    throw new Error('broken before');\n  },\n});\n",
        ),
    ]);
    let mut h = harness(ws.path());
    let root = h.state().workspace.root().unwrap().to_path_buf();
    h.state_mut().state.trust_workspace(&root);

    // 1. Send fails in `before` -> auto-switches to Scripts tab with jumpable `users.http.js:3`.
    click(&mut h, "users.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    assert_eq!(h.state().session.response.tab, ResponseTab::Scripts);
    assert!(h.query_by_label("users.http.js:3").is_some());

    // 2. Click `users.http.js:3` -> opens sidecar at line 3 AND keeps Scripts report visible!
    click(&mut h, "users.http.js:3");
    assert_eq!(
        h.state().workspace.buffer().unwrap().path(),
        Path::new("users.http.js")
    );
    assert_eq!(h.state().session.response.tab, ResponseTab::Scripts);
    assert!(h.state().session.response.script_report.is_some());
    assert!(h.query_by_label("← users.http").is_some());

    // 3. Fix the script right inside the open `.http.js` buffer and press Ctrl+Enter directly!
    {
        let buf = h.state_mut().workspace.buffer_mut().unwrap();
        buf.set_text("posterman.script({\n  after(req, res) {\n    test('ok', () => { expect(res.status).toBe(200); });\n    vars.set('token', res.json().token);\n    vars.set('last_id', res.json().id);\n  },\n});\n");
    }
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server.received();

    // Autosaved sidecar ran, response succeeded (cached as @getUser), and Session (3) shows
    // the 2 script vars + 1 cached response!
    assert_eq!(
        h.state().session.response.response.as_ref().unwrap().status,
        200
    );
    assert_eq!(
        h.state().workspace.script_vars().get("token"),
        Some("sec_1234")
    );
    assert_eq!(
        h.state().workspace.script_vars().get("last_id"),
        Some("u_9")
    );
    assert!(h.query_by_label("Session (3)").is_some());

    // Open Session (3) popover -> non-secret `last_id` can be revealed; secret `token` stays masked.
    click(&mut h, "Session (3)");
    assert!(h.query_by_label("Show").is_some());
    click(&mut h, "Show");
    assert!(h.query_by_label("u_9").is_some());
    assert!(h.query_by_label("sec_1234").is_none());
}

#[test]
fn plus_script_button_scaffolds_and_opens_sidecar_with_request_ids() {
    let ws = workspace(&[(
        "orders.http",
        "### List\n# @name list_orders\nGET https://example.test/orders\n",
    )]);
    let mut h = harness(ws.path());

    click(&mut h, "orders.http");
    assert!(h.query_by_label("+ Script").is_some());
    click(&mut h, "+ Script");

    let buffer = h.state().workspace.buffer().expect("sidecar opened");
    assert_eq!(buffer.path(), Path::new("orders.http.js"));
    assert_eq!(buffer.syntax_kind(), SyntaxKind::Js);
    assert!(buffer.text().contains("list_orders: {"));
    assert!(ws.path().join("orders.http.js").is_file());
    assert!(h.query_by_label("← orders.http").is_some());
}
