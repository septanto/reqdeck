use super::*;
use std::sync::mpsc;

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
            "beforeEach((req) => { req.setHeader('X-From-Script', 'yes'); });\n",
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
    assert!(h.query_by_label("Script not trusted").is_some());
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
    click(&mut h, FILES_MENU);
    click(&mut h, "Refresh");
    click(&mut h, "bypass.http");
    click_in_menu(&mut h, "Main menu", "Run scripts");
    assert!(!h.state().scripts_enabled);
    assert!(h.query_by_label("Script off").is_some());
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
            "beforeEach((req) => { req.setHeader('X-Trusted', '1'); });\n",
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
        h.get_by_role_and_label(Role::Button, "users.http").click();
        h.run_steps(3);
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
        h.get_by_role_and_label(Role::Button, "users.http").click();
        h.run_steps(3);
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
            "// @timeout 2000\nbeforeEach(() => { while (true) {} });\n",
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
            "afterEach((res) => { vars.set('token', res.json().tok); });\n",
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
    assert!(h.query_by_label("Session 1").is_none());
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
            "beforeEach(() => {\n  throw new Error('broken before');\n});\n",
        ),
    ]);
    let mut h = harness(ws.path());
    let root = h.state().workspace.root().unwrap().to_path_buf();
    h.state_mut().state.trust_workspace(&root);

    // 1. Send fails in `beforeEach` -> auto-switches to Scripts tab with jumpable `users.http.js:2`.
    click(&mut h, "users.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    assert_eq!(h.state().session.response.tab, ResponseTab::Scripts);
    assert!(h.query_by_label("users.http.js:2").is_some());

    // 2. Click `users.http.js:2` -> opens sidecar at line 2 AND keeps Scripts report visible!
    click(&mut h, "users.http.js:2");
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
        buf.edit_text(|t| {
            *t = "afterEach((res) => {\n  test('ok', () => { expect(res.status).toBe(200); });\n  vars.set('token', res.json().token);\n  vars.set('last_id', res.json().id);\n});\n".into();
        });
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
        h.state()
            .workspace
            .script_vars()
            .as_values_ref()
            .get("token")
            .map(String::as_str),
        Some("sec_1234")
    );
    assert_eq!(
        h.state()
            .workspace
            .script_vars()
            .as_values_ref()
            .get("last_id")
            .map(String::as_str),
        Some("u_9")
    );
    assert!(h.query_by_label("Session 3").is_some());

    // Open Session (3) popover -> non-secret `last_id` can be revealed; secret `token` stays masked.
    click(&mut h, "Session 3");
    assert!(h.query_by_label("Show").is_some());
    click(&mut h, "Show");
    assert!(h.query_by_label("u_9").is_some());
    assert!(h.query_by_label("sec_1234").is_none());
}

#[test]
fn create_script_menu_item_scaffolds_and_opens_sidecar_with_request_ids() {
    let ws = workspace(&[(
        "orders.http",
        "### List\n# @name list_orders\nGET https://example.test/orders\n",
    )]);
    let mut h = harness(ws.path());

    click(&mut h, "orders.http");
    click_in_menu(&mut h, CARDS_MENU, "Create script…");

    let buffer = h.state().workspace.buffer().expect("sidecar opened");
    assert_eq!(buffer.path(), Path::new("orders.http.js"));
    assert_eq!(buffer.syntax_kind(), SyntaxKind::Js);
    assert!(buffer.text().contains("request(\"list_orders\", {"));
    assert!(ws.path().join("orders.http.js").is_file());
    assert!(h.query_by_label("← orders.http").is_some());
}

#[test]
fn js_snippets_menu_shows_unhooked_request_stubs_and_inserts_into_buffer() {
    let ws = workspace(&[
        (
            "api.http",
            "### Login\n# @name login\nPOST https://example.test/login\n\n### Create user\n# @name create_user\nPOST https://example.test/users\n",
        ),
        ("api.http.js", "request(\"login\", {});\n"),
    ]);
    let mut h = harness(ws.path());

    click(&mut h, "api.http.js");
    click(&mut h, "Insert");
    assert!(
        h.query_by_label("request(\"create_user\")").is_some(),
        "unhooked # @name should appear in the Insert menu"
    );
    assert!(
        h.query_by_label("request(\"login\")").is_none(),
        "already-hooked # @name should not appear in unhooked stubs"
    );

    click(&mut h, "request(\"create_user\")");
    let buffer = h.state().workspace.buffer().unwrap();
    assert!(buffer.is_dirty());
    assert!(buffer.text().contains("request(\"create_user\", {"));
    assert!(h.state().status.contains("Inserted"));
}

#[test]
fn js_api_reference_popover_inserts_selected_entry() {
    let ws = workspace(&[
        ("api.http", "### Ping\nGET https://example.test/ping\n"),
        ("api.http.js", "beforeEach((req) => {\n  \n});\n"),
    ]);
    let mut h = harness(ws.path());

    click(&mut h, "api.http.js");
    click_in_menu(&mut h, "Insert", "API reference…");
    h.state_mut().js_api_ref_filter = "setHeader".into();
    h.run_steps(2);
    assert!(
        h.query_by_label("Insert req.setHeader(name, value)")
            .is_some()
    );
    assert!(
        h.query_by_label("Insert beforeEach((req, ctx) => { ... })")
            .is_none(),
        "non-matching entries should be filtered out"
    );

    click(&mut h, "Insert req.setHeader(name, value)");
    let buffer = h.state().workspace.buffer().unwrap();
    assert!(buffer.is_dirty());
    assert!(buffer.text().contains("req.setHeader("));
}

#[test]
fn rerun_request_picker_runs_selected_block_from_paired_http() {
    let server = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
    let ws = workspace(&[
        (
            "multi.http",
            &format!(
                "### First\nGET {}/one\n\n### Second\n# @name second_req\nPOST {}/two\n",
                server.url, server.url
            ),
        ),
        (
            "multi.http.js",
            "beforeEach((req) => { req.setHeader('X-Picked', 'yes'); });\n",
        ),
    ]);
    let mut h = harness(ws.path());
    h.state_mut().state.trust_workspace(ws.path());

    click(&mut h, "multi.http.js");
    assert!(h.query_by_label("Re-run First").is_some());
    assert!(h.query_by_label("Choose request to re-run").is_some());

    click(&mut h, "Choose request to re-run");
    click(&mut h, "POST Second (#second_req)");
    wait_for_response(&mut h);

    let received = server.received();
    assert_eq!(received.path, "/two");
    assert_eq!(received.header("x-picked"), Some("yes"));
    assert!(h.query_by_label("Re-run Second").is_some());
}

#[test]
fn json_tree_context_menu_offers_copy_as_expect_and_vars_set() {
    let server = TestServer::start(200, "application/json", r#"{"access_token":"abc"}"#).unwrap();
    let ws = workspace(&[("tok.http", &format!("### Token\nGET {}/tok\n", server.url))]);
    let mut h = harness(ws.path());

    click(&mut h, "tok.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server.received();

    // Open context menu on the JSON leaf row and verify both JS copy actions exist.
    let node = h.get_by_label_contains("\"access_token\": \"abc\"").rect();
    h.input_mut()
        .events
        .push(egui::Event::PointerMoved(node.center()));
    h.run_steps(2);
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: node.center(),
        button: egui::PointerButton::Secondary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(1);
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: node.center(),
        button: egui::PointerButton::Secondary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(2);

    assert!(h.query_by_label("Copy as expect(...)").is_some());
    assert!(h.query_by_label("Copy as vars.set(...)").is_some());
    click(&mut h, "Copy as expect(...)");
}

#[test]
fn js_completion_popup_opens_navigates_accepts_and_dismisses() {
    let ws = workspace(&[("api.http.js", "beforeEach((req) => {\n  req\n});\n")]);
    let mut h = harness(ws.path());
    click(&mut h, "api.http.js");

    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);

    // Move caret immediately after `req` on line 2.
    let req_end = h
        .state()
        .workspace
        .buffer()
        .unwrap()
        .text()
        .find("  req")
        .unwrap()
        + "  req".len();
    {
        let app = h.state_mut();
        let buf = app.workspace.buffer().unwrap();
        let editor_state = app.code_editors.get_mut(Path::new("api.http.js")).unwrap();
        editor_state.jump_to(
            buf,
            req_end,
            None,
            crate::code_editor::state::ScrollRequest::Minimal,
        );
        editor_state.request_focus = true;
    }
    h.run_steps(2);

    // Typing '.' opens the completion popup with `req.*` members.
    h.event(egui::Event::Text(".".into()));
    h.run_steps(2);
    assert!(
        h.state()
            .completion_popup
            .is_active_for(Path::new("api.http.js"))
    );
    assert!(h.state().completion_popup.items().len() > 3);
    assert_eq!(h.state().completion_popup.selected_index(), 0);

    // Down arrow advances selection; Escape dismisses.
    h.event(egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(2);
    assert_eq!(h.state().completion_popup.selected_index(), 1);

    h.event(egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(2);
    assert!(
        !h.state()
            .completion_popup
            .is_active_for(Path::new("api.http.js"))
    );

    // Typing `setH` reopens filtered to `setHeader`; Enter accepts it as a single undoable edit.
    h.event(egui::Event::Text("setH".into()));
    h.run_steps(2);
    assert!(
        h.state()
            .completion_popup
            .is_active_for(Path::new("api.http.js"))
    );
    assert_eq!(h.state().completion_popup.items()[0].label, "setHeader");

    h.event(egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(2);
    assert!(
        !h.state()
            .completion_popup
            .is_active_for(Path::new("api.http.js"))
    );
    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .contains("req.setHeader()")
    );

    // Ctrl+Z undoes the accepted completion cleanly.
    h.event(egui::Event::Key {
        key: egui::Key::Z,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers {
            command: true,
            ctrl: true,
            ..Default::default()
        },
    });
    h.run_steps(2);
    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .contains("req.setH\n")
    );
}

#[test]
fn js_live_diagnostics_pill_shows_errors_and_warnings_and_jumps_on_click() {
    let ws = workspace(&[
        (
            "api.http",
            "### Login\n# @name login\nGET https://api.test/login\n",
        ),
        (
            "api.http.js",
            "// header\nrequest(\"typo\", {});\nconst ok = 1;\nconst = 1;\n",
        ),
    ]);
    let mut h = harness(ws.path());
    click(&mut h, "api.http.js");

    // Header pill displays 1 syntax error + 1 unmatched request ID warning.
    assert!(h.query_by_label("1 error · 1 warning").is_some());

    // First click jumps to line 2 (`request("typo", {})`), second click jumps to line 4 (`const = 1;`).
    click(&mut h, "1 error · 1 warning");
    let line_after_first = {
        let app = h.state();
        let st = app.code_editors.get(Path::new("api.http.js")).unwrap();
        st.line_index.byte_to_line(st.selection.head) + 1
    };
    assert_eq!(line_after_first, 2);

    click(&mut h, "1 error · 1 warning");
    let line_after_second = {
        let app = h.state();
        let st = app.code_editors.get(Path::new("api.http.js")).unwrap();
        st.line_index.byte_to_line(st.selection.head) + 1
    };
    assert_eq!(line_after_second, 4);
}

const HOOKS: &str = "afterEach(() => {});

request(\"get_token\", {
  before(req) {
    req.setHeader(\"X-From-Card\", \"1\");
  },
  after(res) {
    test(\"is created\", () => {
      expect(res.status).toBe(201);
    });
  },
});

request(\"shared\", { after: checkToken });
function checkToken() {}
";

fn script_card_workspace(url: &str) -> tempfile::TempDir {
    workspace(&[
        (
            "api.http",
            &format!(
                "### Token\n# @name get_token\nPOST {url}/token\n\nbody\n\n### Shared\n# @name shared\nGET {url}/s\n\n### Plain\nGET {url}/p\n"
            ),
        ),
        ("api.http.js", HOOKS),
    ])
}

fn trust(h: &mut Harness<'_, ReqDeckApp>, root: &Path) {
    let root = root.canonicalize().unwrap();
    h.state_mut().state.trust_workspace(&root);
}

/// Window tall enough to show several expanded cards above the response panel.
fn tall_harness(root: &Path) -> Harness<'static, ReqDeckApp> {
    let mut h = harness(root);
    h.set_size(egui::vec2(1000.0, 1600.0));
    h.run_steps(2);
    h
}

/// Number of cards showing `text`. The response panel shows its own summary below them.
fn card_results(h: &Harness<'_, ReqDeckApp>, text: &str) -> usize {
    let panel_top = h.get_by_label(RESPONSE_MENU).rect().min.y;
    h.query_all_by_label(text)
        .filter(|node| node.rect().min.y < panel_top)
        .count()
}

/// Text of the read-only script editor named `label`.
fn hook_code(h: &Harness<'_, ReqDeckApp>, label: &str) -> Option<String> {
    h.query_all_by_role(Role::MultilineTextInput)
        .find(|node| node.accesskit_node().label().as_deref() == Some(label))
        .and_then(|node| node.accesskit_node().value())
}

fn focus_hook(h: &mut Harness<'_, ReqDeckApp>, label: &str) {
    h.get_all_by_role(Role::MultilineTextInput)
        .find(|node| node.accesskit_node().label().as_deref() == Some(label))
        .unwrap()
        .click();
    h.run_steps(2);
}

/// Type at the end of the script editor named `label`.
fn append_to_hook(h: &mut Harness<'_, ReqDeckApp>, label: &str, text: &str) {
    focus_hook(h, label);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::End);
    h.run_steps(1);
    h.event(egui::Event::Paste(text.into()));
    h.run_steps(3);
}

fn paired_text<'a>(h: &'a Harness<'_, ReqDeckApp>) -> &'a str {
    let script = h.state().workspace.paired_script().unwrap();
    script
        .map_err(|error| &error.message)
        .unwrap()
        .buffer()
        .text()
}

#[test]
fn card_tabs_show_each_requests_own_hooks() {
    let ws = script_card_workspace("http://127.0.0.1:9");
    let mut h = tall_harness(ws.path());
    click(&mut h, "api.http");

    // Collapsed rows mark the two requests that have a script.
    assert_eq!(h.query_all_by_label("Has a script").count(), 2);

    click(&mut h, "Token");
    assert_eq!(h.query_all_by_label("Has a script").count(), 1);
    assert!(h.query_by_label("Request body").is_some());
    click(&mut h, "Before send");
    assert_eq!(
        hook_code(&h, "Before send").as_deref(),
        Some("req.setHeader(\"X-From-Card\", \"1\");")
    );
    click(&mut h, "After response");
    assert_eq!(hook_code(&h, "Before send"), None);
    assert_eq!(
        hook_code(&h, "After response").as_deref(),
        Some("test(\"is created\", () => {\n  expect(res.status).toBe(201);\n});")
    );
    assert!(
        h.query_by_label("Scripts run once you trust them on the next send")
            .is_some()
    );

    // Collapse it; a hook defined elsewhere shows only the line responsible.
    click(&mut h, "Token");
    click(&mut h, "Shared");
    click(&mut h, "After response");
    assert_eq!(
        hook_code(&h, "After response").as_deref(),
        Some("request(\"shared\", { after: checkToken });")
    );
    // It takes focus for copying, but ignores typing.
    focus_hook(&mut h, "After response");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("x".into()));
    h.event(egui::Event::Paste("y".into()));
    h.key_press(egui::Key::Backspace);
    h.run_steps(2);
    assert_eq!(
        hook_code(&h, "After response").as_deref(),
        Some("request(\"shared\", { after: checkToken });")
    );
    assert!(!h.state().workspace.has_unsaved_changes());
    click(&mut h, "Before send");
    assert_eq!(hook_code(&h, "Before send").as_deref(), Some(""));

    click(&mut h, "Shared");
    click(&mut h, "Plain");
    click(&mut h, "Before send");
    assert!(
        h.query_by_label("The first edit adds # @name plain")
            .is_some()
    );
    assert_eq!(
        fs::read_to_string(ws.path().join("api.http.js")).unwrap(),
        HOOKS
    );
}

#[test]
fn card_tabs_show_results_until_the_script_changes() {
    let server = TestServer::start(200, "text/plain", "ok").unwrap();
    let ws = script_card_workspace(&server.url);
    let mut h = tall_harness(ws.path());
    trust(&mut h, ws.path());
    click(&mut h, "api.http");
    click(&mut h, "Token");
    click(&mut h, "After response");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    assert_eq!(server.received().header("x-from-card"), Some("1"));

    assert_eq!(card_results(&h, "1 failed"), 1);
    assert!(
        h.query_all_by_label_contains("Line 9: is created:")
            .next()
            .is_some()
    );
    assert!(
        h.query_by_label("afterEach runs next, for every request in this file")
            .is_some()
    );

    // Results stay with their request while another one is active.
    click(&mut h, "Plain");
    assert_eq!(card_results(&h, "1 failed"), 1);

    // Each tab reports only its own hook.
    click(&mut h, "Plain");
    click(&mut h, "Before send");
    assert_eq!(card_results(&h, "1 failed"), 0);
    click(&mut h, "After response");

    // The run no longer matches the script once it changes on disk.
    fs::write(
        ws.path().join("api.http.js"),
        HOOKS.replace("toBe(201)", "toBe(200)"),
    )
    .unwrap();
    click_in_menu(&mut h, FILES_MENU, "Refresh");
    assert!(
        hook_code(&h, "After response")
            .unwrap()
            .contains("toBe(200)")
    );
    assert!(h.query_by_label("Last run: 1 failed").is_some());
    assert!(h.query_all_by_label_contains("Line 9").next().is_none());
}

#[test]
fn card_script_link_opens_the_hook() {
    let ws = script_card_workspace("http://127.0.0.1:9");
    write_file(
        ws.path(),
        "bare.http",
        "### Bare\n# @name bare\nGET http://a.test\n",
    );
    let mut h = tall_harness(ws.path());
    click(&mut h, "api.http");
    click(&mut h, "Token");
    click(&mut h, "After response");
    click(&mut h, "Open api.http.js");
    let state = h.state();
    let buffer = state.workspace.buffer().unwrap();
    assert_eq!(buffer.path(), Path::new("api.http.js"));
    let cursor = state.workspace.cursor_index();
    assert_eq!(
        reqdeck_core::parser::cursor_line(buffer.text(), cursor) + 1,
        8
    );

    click(&mut h, "bare.http");
    click(&mut h, "Before send");
    assert!(
        h.query_by_label("The first edit creates bare.http.js")
            .is_some()
    );
    assert!(!ws.path().join("bare.http.js").exists());
}

#[test]
fn unreadable_script_is_explained_in_the_card() {
    let ws = workspace(&[("a.http", "### A\n# @name a\nGET http://a.test\n")]);
    fs::write(ws.path().join("a.http.js"), [0xff, 0xfe]).unwrap();
    let mut h = tall_harness(ws.path());
    click(&mut h, "a.http");
    click(&mut h, "After response");
    assert!(
        h.query_by_label("The script file could not be opened.")
            .is_some()
    );
}

#[test]
fn hooks_edited_in_cards_change_only_their_own_lines_and_run_on_send() {
    let server = TestServer::start(201, "text/plain", "ok").unwrap();
    let ws = script_card_workspace(&server.url);
    let sidecar = ws.path().join("api.http.js");
    let mut h = tall_harness(ws.path());
    trust(&mut h, ws.path());
    click(&mut h, "api.http");
    click(&mut h, "Token");
    click(&mut h, "Before send");
    append_to_hook(&mut h, "Before send", "\nreq.setHeader(\"X-Two\", \"2\");");
    let edited = HOOKS.replace(
        "\"1\");\n",
        "\"1\");\n    req.setHeader(\"X-Two\", \"2\");\n",
    );
    assert_eq!(paired_text(&h), edited);
    assert!(h.query_by_label("· Unsaved changes").is_some());
    assert_eq!(fs::read_to_string(&sidecar).unwrap(), HOOKS);

    // Half-typed code in one hook leaves the other one editable, and undo still works after
    // coming back to the tab.
    append_to_hook(&mut h, "Before send", "\nif (x) {");
    click(&mut h, "After response");
    append_to_hook(&mut h, "After response", " // done");
    assert!(paired_text(&h).contains("if (x) {\n  },\n"));
    assert!(paired_text(&h).contains("    }); // done\n  },\n"));
    click(&mut h, "Before send");
    focus_hook(&mut h, "Before send");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(3);
    let edited = edited.replace("    });\n  },", "    }); // done\n  },");
    assert_eq!(paired_text(&h), edited);

    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    assert_eq!(server.received().header("x-two"), Some("2"));
    assert_eq!(fs::read_to_string(&sidecar).unwrap(), edited);

    // Results of that run are out of date after the next edit, even once it is saved.
    click(&mut h, "After response");
    assert_eq!(card_results(&h, "1 passed"), 1);
    append_to_hook(&mut h, "After response", "!");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::S);
    h.run_steps(2);
    assert!(!h.state().workspace.has_unsaved_changes());
    assert!(h.query_by_label("Last run: 1 passed").is_some());
}

#[test]
fn script_changed_outside_can_be_reloaded_from_the_card() {
    let ws = script_card_workspace("http://127.0.0.1:9");
    let sidecar = ws.path().join("api.http.js");
    let mut h = tall_harness(ws.path());
    trust(&mut h, ws.path());
    click(&mut h, "api.http");
    click(&mut h, "Token");
    click(&mut h, "Before send");
    append_to_hook(&mut h, "Before send", " // mine");
    let theirs = HOOKS.replace("X-From-Card", "X-Theirs");
    fs::write(&sidecar, &theirs).unwrap();

    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().session.http_worker.is_none());
    assert!(
        h.query_by_label("Not saved: api.http.js changed outside ReqDeck")
            .is_some()
    );
    assert!(
        h.query_by_label("Your edit is kept here. Sending is paused.")
            .is_some()
    );
    assert!(hook_code(&h, "Before send").unwrap().ends_with("// mine"));
    assert_eq!(fs::read_to_string(&sidecar).unwrap(), theirs);

    click(&mut h, "Discard edit and reload");
    assert_eq!(
        hook_code(&h, "Before send").as_deref(),
        Some("req.setHeader(\"X-Theirs\", \"1\");")
    );
    assert!(!h.state().workspace.has_unsaved_changes());
    assert!(h.query_by_label("Open api.http.js").is_some());
}

#[test]
fn card_hooks_complete_renamed_parameters() {
    let ws = workspace(&[
        ("a.http", "### A\n# @name a\nGET http://a.test\n"),
        ("a.http.js", "request(\"a\", { before(outgoing) {} });\n"),
    ]);
    let mut h = tall_harness(ws.path());
    click(&mut h, "a.http");
    click(&mut h, "Before send");
    focus_hook(&mut h, "Before send");
    h.event(egui::Event::Text("outgoing".into()));
    h.run_steps(1);
    h.event(egui::Event::Text(".".into()));
    h.run_steps(1);
    h.event(egui::Event::Text("setH".into()));
    h.run_steps(2);
    assert_eq!(h.state().completion_popup.items()[0].label, "setHeader");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(
        paired_text(&h),
        "request(\"a\", { before(outgoing) {\n  outgoing.setHeader()\n} });\n"
    );

    // The list closes with its editor.
    h.event(egui::Event::Text("va".into()));
    h.run_steps(2);
    assert!(h.state().completion_popup.active_editor().is_some());
    click(&mut h, "Request body");
    h.run_steps(1);
    assert!(h.state().completion_popup.active_editor().is_none());
}

#[test]
fn first_script_is_created_by_typing_in_the_card() {
    let server = TestServer::start(200, "text/plain", "ok").unwrap();
    let ws = workspace(&[(
        "new.http",
        &format!(
            "### Get token\n// note\nGET {}/t\n\n### Get token\nGET {0}/u\n",
            server.url
        ),
    )]);
    let sidecar = ws.path().join("new.http.js");
    let mut h = tall_harness(ws.path());
    trust(&mut h, ws.path());
    click(&mut h, "new.http");
    h.get_all_by_label("Get token").next().unwrap().click();
    h.run_steps(3);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    server.received();

    // Looking at the tab, or typing only spaces, changes nothing.
    click(&mut h, "Before send");
    assert!(
        h.query_by_label("The first edit adds # @name get_token and creates new.http.js")
            .is_some()
    );
    focus_hook(&mut h, "Before send");
    h.event(egui::Event::Text(" ".into()));
    h.run_steps(2);
    assert!(!sidecar.exists());
    assert!(!h.state().workspace.has_unsaved_changes());
    h.key_press(egui::Key::Backspace);
    h.run_steps(2);

    for text in ["r", "eq.setHeader(\"X-New\", \"1\");"] {
        h.event(egui::Event::Text(text.into()));
        h.run_steps(2);
    }
    let created = "request(\"get_token\", {\n  before(req, ctx) {\n    req.setHeader(\"X-New\", \"1\");\n  },\n});\n";
    assert_eq!(paired_text(&h), created);
    let http = h.state().workspace.buffer().unwrap().text().to_owned();
    assert!(http.starts_with("### Get token\n// note\n# @name get_token\nGET "));
    // The response from before the request had a name is still shown.
    assert!(h.state().session.response.response.is_some());

    // The editor kept its undo history through the change.
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(2);
    assert_eq!(hook_code(&h, "Before send").as_deref(), Some(""));
    assert!(paired_text(&h).contains("before(req, ctx) {},"));
    h.key_press_modifiers(
        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        egui::Key::Z,
    );
    h.run_steps(2);
    assert_eq!(paired_text(&h), created);

    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::S);
    h.run_steps(2);
    assert_eq!(fs::read_to_string(&sidecar).unwrap(), created);

    // A second request with the same title gets its own name.
    h.get_all_by_label("Get token").last().unwrap().click();
    h.run_steps(3);
    h.get_all_by_label("After response").last().unwrap().click();
    h.run_steps(3);
    assert!(
        h.query_by_label("The first edit adds # @name get_token_2")
            .is_some()
    );
}

#[test]
fn starters_and_insert_menu_offer_what_fits_the_hook() {
    let ws = workspace(&[
        ("a.http", "### A\n# @name a\nGET http://a.test\n"),
        (
            "a.http.js",
            "request(\"a\", {\n  before(req) {\n  },\n});\n",
        ),
    ]);
    let mut h = tall_harness(ws.path());
    click(&mut h, "a.http");
    click(&mut h, "Before send");
    click(&mut h, "Set header");
    // The header name is selected, ready to be replaced.
    h.event(egui::Event::Text("X-Id".into()));
    h.run_steps(3);
    assert_eq!(
        hook_code(&h, "Before send").as_deref(),
        Some("req.setHeader(\"X-Id\", crypto.uuid());")
    );
    assert!(h.query_by_label("Set header").is_none());

    // A statement goes on its own line. This hook has no `ctx`, so one snippet is off.
    h.get_all_by_role_and_label(Role::Button, "Insert")
        .last()
        .unwrap()
        .click();
    h.run_steps(3);
    assert!(h.query_by_label("Test status 200 & JSON key").is_none());
    assert!(h.query_by_label("beforeEach hook").is_none());
    assert!(
        h.get_by_label("Guard request against prod env")
            .accesskit_node()
            .is_disabled()
    );
    click(&mut h, "Require variable (throws if missing)");
    assert_eq!(
        hook_code(&h, "Before send").as_deref(),
        Some("req.setHeader(\"X-Id\", crypto.uuid());\nconst token = vars.require(\"token\");")
    );

    click(&mut h, "After response");
    click(&mut h, "Check time");
    assert_eq!(
        paired_text(&h),
        "request(\"a\", {\n  before(req) {\n    req.setHeader(\"X-Id\", crypto.uuid());\n    const token = vars.require(\"token\");\n  },\n  after(res, req, ctx) {\n    expect(res.elapsedMs).toBeLessThan(1000);\n  },\n});\n"
    );
}

#[test]
fn failed_script_creation_keeps_the_typed_text() {
    let ws = workspace(&[("a.http", "### A\nGET http://a.test\n")]);
    let mut h = tall_harness(ws.path());
    click(&mut h, "a.http");
    click(&mut h, "Before send");
    // The script appears behind the app's back, so it must not be replaced.
    fs::write(ws.path().join("a.http.js"), "// theirs\n").unwrap();
    focus_hook(&mut h, "Before send");
    h.event(egui::Event::Text("mine".into()));
    h.run_steps(2);
    assert!(h.state().error.as_ref().unwrap().contains("already exists"));
    assert_eq!(hook_code(&h, "Before send").as_deref(), Some("mine"));
    assert_eq!(
        fs::read_to_string(ws.path().join("a.http.js")).unwrap(),
        "// theirs\n"
    );

    // Once the file list is refreshed, the next edit adds the hook to that script.
    click_in_menu(&mut h, FILES_MENU, "Refresh");
    focus_hook(&mut h, "Before send");
    h.event(egui::Event::Text("!".into()));
    h.run_steps(2);
    assert!(paired_text(&h).starts_with("// theirs\n\nrequest(\"a\", {\n  before(req, ctx) {\n"));
}

#[test]
fn request_name_edited_in_the_card_keeps_its_script_and_response() {
    let server = TestServer::start(201, "text/plain", "ok").unwrap();
    let ws = script_card_workspace(&server.url);
    let mut h = tall_harness(ws.path());
    trust(&mut h, ws.path());
    click(&mut h, "api.http");
    click(&mut h, "Token");
    click(&mut h, "Before send");
    append_to_hook(&mut h, "Before send", " // mine");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);

    // A name that is taken can't be committed.
    let type_name = |h: &mut Harness<'_, ReqDeckApp>, name: &str| {
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.event(egui::Event::Text(name.into()));
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
    };
    click(&mut h, "@get_token");
    type_name(&mut h, "shared");
    let problem = "Another request in this file has this name";
    assert!(h.query_by_label(problem).is_some());
    assert_eq!(paired_text(&h).matches("get_token").count(), 1);

    type_name(&mut h, "login");
    assert!(h.query_by_label(problem).is_none());
    assert!(h.query_by_label("@login").is_some());
    assert!(paired_text(&h).contains("request(\"login\", {"));
    let http = h.state().workspace.buffer().unwrap().text();
    assert!(http.contains("# @name login\n") && !http.contains("get_token"));
    assert!(h.state().session.response.response.is_some());
    click(&mut h, "After response");
    assert_eq!(card_results(&h, "Last run: 1 passed"), 1);

    // The script editor kept its undo history.
    click(&mut h, "Before send");
    focus_hook(&mut h, "Before send");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(3);
    assert!(!paired_text(&h).contains("// mine"));
    assert!(paired_text(&h).contains("request(\"login\", {"));

    // Leaving the field with an unusable name changes nothing.
    click(&mut h, "@login");
    h.event(egui::Event::Text("not valid".into()));
    h.run_steps(2);
    click(&mut h, "Before send");
    assert!(h.query_by_label("@login").is_some());
}

#[test]
fn unnamed_requests_get_a_name_from_the_card_menu() {
    let ws = workspace(&[("a.http", "### First\nGET http://a.test\n")]);
    let mut h = tall_harness(ws.path());
    click(&mut h, "a.http");
    h.get_by_label("First").click_secondary();
    h.run_steps(3);
    click(&mut h, "Add @name");
    h.event(egui::Event::Text("first".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        "### First\n# @name first\nGET http://a.test\n"
    );
}

#[test]
fn multi_card_script_completion_stays_open_and_accepts_in_both_cards() {
    let ws = workspace(&[
        (
            "api.http",
            "### One\n# @name one\nGET http://one.test\n\n### Two\n# @name two\nGET http://two.test\n",
        ),
        (
            "api.http.js",
            "request(\"one\", {\n  before(req) {\n    \n  },\n});\nrequest(\"two\", {\n  before(req) {\n    \n  },\n});\n",
        ),
    ]);
    let mut h = tall_harness(ws.path());
    click(&mut h, "api.http");
    click(&mut h, "One");
    click(&mut h, "Two");
    // Open Before send on both cards simultaneously.
    for idx in 0..2 {
        h.query_all_by_label("Before send")
            .filter(|node| node.accesskit_node().role() == Role::Button)
            .nth(idx)
            .unwrap()
            .click();
        h.run_steps(2);
    }

    let focus_nth_editor = |h: &mut Harness<'_, ReqDeckApp>, idx: usize| {
        h.get_all_by_role(Role::MultilineTextInput)
            .filter(|node| node.accesskit_node().label().as_deref() == Some("Before send"))
            .nth(idx)
            .unwrap()
            .click();
        h.run_steps(2);
    };

    // Card 1: type `req.setH` and accept with Enter while Card 2's script tab is also open.
    focus_nth_editor(&mut h, 0);
    h.event(egui::Event::Text("req.setH".into()));
    h.run_steps(3);
    assert!(
        h.state()
            .completion_popup
            .items()
            .iter()
            .any(|item| item.label == "setHeader"),
        "popup should remain open for Card 1 when Card 2 also renders a script tab"
    );
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(paired_text(&h).contains("req.setHeader("));

    // Card 2: type `req.setQ` and accept with Enter while Card 1's script tab is also open.
    focus_nth_editor(&mut h, 1);
    h.event(egui::Event::Text("req.setQ".into()));
    h.run_steps(3);
    assert!(
        h.state()
            .completion_popup
            .items()
            .iter()
            .any(|item| item.label == "setQuery"),
        "popup should remain open for Card 2 when Card 1 also renders a script tab"
    );
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(paired_text(&h).contains("req.setQuery("));
}

#[test]
fn read_only_hook_reason_remains_visible_when_untrusted_or_scripts_disabled() {
    let ws = script_card_workspace("http://unused.test");
    let mut h = tall_harness(ws.path());
    // Workspace is untrusted by default.
    click(&mut h, "api.http");
    click(&mut h, "Shared");
    click(&mut h, "After response");
    assert!(
        h.query_by_label("This hook isn't written out in place, so edit it in the file")
            .is_some(),
        "untrusted workspace must not hide the read-only hook reason"
    );

    // Turning scripts off must also keep the read-only reason visible.
    h.state_mut().scripts_enabled = false;
    h.run_steps(2);
    assert!(
        h.query_by_label("This hook isn't written out in place, so edit it in the file")
            .is_some(),
        "disabled scripts must not hide the read-only hook reason"
    );
}

#[test]
fn inline_request_name_blur_keeps_send_clears_on_raw_and_updates_cached_as() {
    let server = TestServer::start(200, "application/json", r#"{"token":"ok"}"#).unwrap();
    let ws = workspace(&[
        (
            "api.http",
            &format!("### Token\n# @name get_token\nGET {}/token\n", server.url),
        ),
        (
            "api.http.js",
            "request(\"get_token\", {\n  after(res) {\n    expect(res.status).toBe(200);\n  },\n});\n",
        ),
    ]);
    let mut h = tall_harness(ws.path());
    trust(&mut h, ws.path());
    click(&mut h, "api.http");

    // Clearing an existing @name to empty shows the validation problem immediately.
    click(&mut h, "@get_token");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.run_steps(2);
    assert!(
        h.query_by_label("Use letters, numbers, _ or -, starting with a letter or _")
            .is_some()
    );

    // Switching to Raw mode cancels the inline @name field so it does not stick open on return.
    click(&mut h, "Raw");
    click(&mut h, "Cards");
    assert!(h.query_by_label("@get_token").is_some());

    // Editing @get_token -> @auth and clicking Send directly commits the rename AND sends.
    click(&mut h, "@get_token");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("auth".into()));
    h.run_steps(2);
    click(&mut h, "Send");
    wait_for_response(&mut h);
    assert!(h.query_by_label("@auth").is_some());
    assert!(paired_text(&h).contains("request(\"auth\", {"));
    assert_eq!(
        h.state().session.response.cached_as.as_deref(),
        Some("auth")
    );

    // Renaming after a response arrived updates `cached_as` so Copy response ref stays valid.
    click(&mut h, "@auth");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("session_auth".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(
        h.state().session.response.cached_as.as_deref(),
        Some("session_auth")
    );
}
