use super::*;
use crate::response::SplitDirection;

#[test]
fn opening_a_file_focuses_the_editor_and_autosaves_on_switch() {
    let dir = workspace(&[("a.http", "GET /a\n"), ("b.http", "GET /b\n")]);
    let mut h = harness(dir.path());
    assert!(h.state().workspace.buffer().is_none());
    click(&mut h, "a.http");
    assert_eq!(
        h.state().workspace.buffer().unwrap().path(),
        Path::new("a.http")
    );
    // Single-request card opens expanded and focuses the URL input immediately.
    h.event(egui::Event::Text("/edited".into()));
    h.run_steps(3);
    click(&mut h, "b.http");
    assert_eq!(
        h.state().workspace.buffer().unwrap().path(),
        Path::new("b.http")
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("a.http")).unwrap(),
        "GET /a/edited\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("b.http")).unwrap(),
        "GET /b\n"
    );
}

#[test]
fn ctrl_enter_sends_query_continuations_and_a_bare_url_file() {
    let (continuation_server, bare_server) = (
        TestServer::start(200, "text/plain", "ok").unwrap(),
        TestServer::start(200, "text/plain", "ok").unwrap(),
    );
    let dir = workspace(&[
        (
            "flow.http",
            &format!(
                "GET {}/posted\n  ?q=hello\n  &x=1\n\nliteral? not sent\n",
                continuation_server.url
            ),
        ),
        ("bare.http", &format!("{}\n", bare_server.url)),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "flow.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    wait_for_response(&mut h);
    let received = continuation_server.received();
    assert_eq!(received.method, "GET");
    assert_eq!(received.path, "/posted?q=hello&x=1");
    assert_eq!(
        received.header("user-agent"),
        Some(concat!("reqdeck/", env!("CARGO_PKG_VERSION")))
    );

    click(&mut h, "bare.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    wait_for_response(&mut h);
    let received = bare_server.received();
    assert_eq!(received.method, "GET");
    assert_eq!(received.path, "/");
    assert!(received.body.is_empty());
}

#[test]
fn unresolved_placeholders_are_never_sent() {
    let server = TestServer::start(200, "text/plain", "ok").unwrap();
    let dir = workspace(&[("flow.http", "")]);
    let mut h = harness(dir.path());
    click(&mut h, "flow.http");
    type_into_focused_editor(&mut h, "GET {{missing}}/users\n");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(4);
    let state = h.state();
    assert!(
        state.session.http_worker.is_none(),
        "must not spawn a worker"
    );
    let error_message = state
        .session
        .response
        .error
        .as_deref()
        .unwrap_or(state.error.as_deref().unwrap_or(state.status.as_str()));
    assert!(
        error_message.contains("missing"),
        "the error should name the variable, got {error_message}"
    );
    // The one-shot server would have been consumed by a real request.
    drop(server);
}

#[test]
fn split_direction_switches_between_horizontal_and_vertical_layout() {
    let dir = workspace(&[("a.http", "GET /a\n")]);
    let mut h = harness(dir.path());
    click(&mut h, "a.http");
    assert_eq!(h.state().prefs.split, SplitDirection::Horizontal);

    let editor_rect = h.get_by_label("HEADERS").rect();
    let response_rect = h.get_by_label("RESPONSE").rect();
    assert!(
        editor_rect.center().y < response_rect.min.y,
        "horizontal split should place request above response: editor={editor_rect:?}, response={response_rect:?}"
    );

    click(&mut h, "Vertical");
    assert_eq!(h.state().prefs.split, SplitDirection::Vertical);

    let editor_rect = h.get_by_label("HEADERS").rect();
    let response_rect = h.get_by_label("RESPONSE").rect();
    assert!(
        editor_rect.max.x < response_rect.min.x,
        "vertical split should place request to the left of response: editor={editor_rect:?}, response={response_rect:?}"
    );
    assert!(
        response_rect.min.y < 80.0,
        "vertical split response header should be at the top of the right pane: {response_rect:?}"
    );

    click(&mut h, "Horizontal");
    assert_eq!(h.state().prefs.split, SplitDirection::Horizontal);

    let editor_rect = h.get_by_label("HEADERS").rect();
    let response_rect = h.get_by_label("RESPONSE").rect();
    assert!(
        editor_rect.center().y < response_rect.min.y,
        "switching back to horizontal should place request above response: editor={editor_rect:?}, response={response_rect:?}"
    );
}

#[test]
fn workspace_chip_keeps_name_and_offers_path_actions() {
    // Workspace switcher lives solely at the top of the sidebar and collapses with it.
    let dir = workspace(&[("nested/deep/a.http", "GET /a\n")]);
    let nested = dir.path().join("nested/deep");
    let mut h = harness(&nested);

    let root = h.state().workspace.root().unwrap().display().to_string();
    let sidebar_ws = h.get_by_label(&root).rect();
    let explorer_menu = h.get_by_label("Explorer menu").rect();
    assert!(
        sidebar_ws.max.y < explorer_menu.min.y,
        "workspace switcher should sit above the explorer bar in the sidebar: ws={sidebar_ws:?} menu={explorer_menu:?}"
    );

    h.get_by_label(&root).click();
    h.run_steps(3);
    assert!(
        h.query_by_label("Copy path").is_some(),
        "clicking the sidebar workspace switcher should open its actions popover"
    );
    assert!(h.query_by_label("Open folder…").is_some());
    assert!(h.query_by_label("Open path…").is_some());

    // Close popover and collapse sidebar: workspace switcher hides with the sidebar
    // rather than moving into the top toolbar.
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    click(&mut h, "Toggle sidebar");
    assert!(
        h.query_by_label(&root).is_none(),
        "collapsed sidebar should not move the workspace switcher into the top toolbar"
    );
}

#[test]
fn explorer_collapse_expand_header_actions_and_filter_bar() {
    let dir = workspace(&[
        ("auth/login.http", "POST https://api.test/login\n"),
        ("env/dev.env", "baseUrl=https://api.test\n"),
        ("users.http", "GET https://api.test/users\n"),
    ]);
    let mut h = harness(dir.path());

    // Folders start expanded, so nested files are visible.
    assert!(h.query_by_label("login.http").is_some());
    assert!(h.query_by_label("dev.env").is_some());

    // Clicking a single folder row collapses and re-expands it.
    click(&mut h, "auth");
    assert!(h.query_by_label("login.http").is_none());
    assert!(h.query_by_label("dev.env").is_some());
    click(&mut h, "auth");
    assert!(h.query_by_label("login.http").is_some());

    // Collapse all folders via the burger menu hides nested files and toggles to Expand all folders.
    click(&mut h, "Explorer menu");
    click(&mut h, "Collapse all folders");
    assert!(h.query_by_label("login.http").is_none());
    assert!(h.query_by_label("dev.env").is_none());
    assert!(h.query_by_label("users.http").is_some());

    // Always-visible search bar auto-expands matching branches even while folders are collapsed.
    h.get_by_role(Role::TextInput).click();
    h.run_steps(2);
    h.event(egui::Event::Text("login".into()));
    h.run_steps(3);
    assert!(h.query_by_label("login.http").is_some());
    assert!(h.query_by_label("users.http").is_none());

    // Clearing the search restores the collapsed tree; "http" ignores `.http` extensions and shows empty state.
    click(&mut h, "Clear search");
    assert!(h.state().explorer_ui.filter_query.is_empty());
    assert!(h.query_by_label("login.http").is_none());
    assert!(h.query_by_label("dev.env").is_none());
    assert!(h.query_by_label("users.http").is_some());
    h.get_by_role(Role::TextInput).click();
    h.run_steps(2);
    h.event(egui::Event::Text("http".into()));
    h.run_steps(3);
    assert!(h.query_by_label("No matching files").is_some());
    assert!(h.query_by_label("users.http").is_none());
    assert!(h.query_by_label("login.http").is_none());
    click(&mut h, "Clear search");
    assert!(h.state().explorer_ui.filter_query.is_empty());
    assert!(h.query_by_label("users.http").is_some());

    // Expand all folders via the burger menu restores nested files.
    click(&mut h, "Explorer menu");
    assert!(h.query_by_label("Expand all folders").is_some());
    click(&mut h, "Expand all folders");
    assert!(h.query_by_label("login.http").is_some());
    assert!(h.query_by_label("dev.env").is_some());

    // Burger menu New folder… creates a folder at workspace root.
    click(&mut h, "Explorer menu");
    click(&mut h, "New folder…");
    h.event(egui::Event::Text("billing".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(dir.path().join("billing").is_dir());
    assert!(h.query_by_label("billing").is_some());
}

#[test]
fn explorer_type_filter_chips_dynamic_counts_and_env_context_menu() {
    use reqdeck_core::explorer::{FileTypeCounts, FileTypeFilter};

    let dir = workspace(&[
        ("auth/login.http", "POST https://api.test/login\n"),
        ("auth/get-token.http", "POST https://api.test/token\n"),
        ("auth/get-token.http.js", "console.log('token');\n"),
        ("env/dev.env", "baseUrl=https://dev.test\n"),
        ("env/prod.env", "baseUrl=https://prod.test\n"),
        (".env.local", "baseUrl=https://local.test\n"),
        ("README.md", "# Docs\n"),
    ]);
    let mut h = harness(dir.path());

    // All 4 chips render on a single row with full workspace counts.
    let all_rect = h.get_by_role_and_label(Role::Button, "All").rect();
    let http_rect = h.get_by_role_and_label(Role::Button, ".http").rect();
    let env_rect = h.get_by_role_and_label(Role::Button, ".env").rect();
    let js_rect = h.get_by_role_and_label(Role::Button, ".js").rect();
    for (name, rect) in [(".http", http_rect), (".env", env_rect), (".js", js_rect)] {
        assert!(
            (rect.center().y - all_rect.center().y).abs() <= 1.0,
            "{name} chip should stay on the same row as All: all={all_rect:?} {name}={rect:?}"
        );
    }
    assert_eq!(
        h.state().explorer_ui.counts(),
        FileTypeCounts {
            total: 7,
            http: 2,
            env: 3,
            js: 1,
        }
    );

    // Collapse all folders, then click `.env` chip -> auto-expands `env/` and hides non-env files.
    click(&mut h, "Explorer menu");
    click(&mut h, "Collapse all folders");
    assert!(h.query_by_label("dev.env").is_none());

    h.get_by_role_and_label(Role::Button, ".env").click();
    h.run_steps(3);
    assert_eq!(h.state().explorer_ui.type_filter, FileTypeFilter::Env);
    assert!(h.query_by_label("dev.env").is_some());
    assert!(h.query_by_label("prod.env").is_some());
    assert!(h.query_by_label(".env.local").is_some());
    assert!(h.query_by_label("login.http").is_none());
    assert!(h.query_by_label("get-token.http.js").is_none());
    assert!(h.query_by_label("README.md").is_none());

    // Right-clicking `env/dev.env` activates it, switching directly to `env/prod.env` updates
    // selection, and clearing reports "Environment cleared".
    context_menu(&mut h, "dev.env", "Set as active environment");
    assert_eq!(
        h.state().workspace.selected_environment(),
        Some(Path::new("env/dev.env"))
    );
    assert!(h.state().status.starts_with("Environment selected"));
    context_menu(&mut h, "prod.env", "Set as active environment");
    assert_eq!(
        h.state().workspace.selected_environment(),
        Some(Path::new("env/prod.env"))
    );
    assert!(h.state().status.starts_with("Environment selected"));
    context_menu(&mut h, "prod.env", "Clear active environment");
    assert_eq!(h.state().workspace.selected_environment(), None);
    assert!(h.state().status.starts_with("Environment cleared"));

    // A root `.env.local` file outside `env/` does not offer "Set as active environment".
    h.get_by_label(".env.local").click_secondary();
    h.run_steps(3);
    assert!(h.query_by_label("Set as active environment").is_none());
    h.key_press(egui::Key::Escape);
    h.run_steps(2);

    // Clicking the active `.env` chip again toggles back to `All`.
    h.get_by_role_and_label(Role::Button, ".env").click();
    h.run_steps(3);
    assert_eq!(h.state().explorer_ui.type_filter, FileTypeFilter::All);
    assert!(h.query_by_label("README.md").is_some());

    // Typing a search query updates chip counts dynamically to match the search text.
    h.get_by_role(Role::TextInput).click();
    h.run_steps(2);
    h.event(egui::Event::Text("token".into()));
    h.run_steps(3);
    assert_eq!(
        h.state().explorer_ui.counts(),
        FileTypeCounts {
            total: 2,
            http: 1,
            env: 0,
            js: 1,
        }
    );
    assert!(h.query_by_role_and_label(Role::Label, "2").is_some());
    assert!(h.query_by_label("get-token.http").is_some());
    assert!(h.query_by_label("get-token.http.js").is_some());
    assert!(h.query_by_label("login.http").is_none());

    // Combining `.js` chip with the `"token"` query narrows to `get-token.http.js` while keeping search counts.
    h.get_by_role_and_label(Role::Button, ".js").click();
    h.run_steps(3);
    assert!(h.query_by_label("get-token.http.js").is_some());
    assert!(h.query_by_label("get-token.http").is_none());
    assert!(h.query_by_role_and_label(Role::Label, "1").is_some());
    assert!(h.query_by_role_and_label(Role::Label, "2").is_none());
    assert_eq!(
        h.state().explorer_ui.counts(),
        FileTypeCounts {
            total: 2,
            http: 1,
            env: 0,
            js: 1,
        }
    );

    // Combining `.env` chip (0 matches for `"token"`) shows empty state; Clear filters resets both.
    h.get_by_role_and_label(Role::Button, ".env").click();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Label, "0").is_some());
    assert!(h.query_by_label("No matching files").is_some());
    click(&mut h, "Clear filters");
    assert!(h.state().explorer_ui.filter_query.is_empty());
    assert_eq!(h.state().explorer_ui.type_filter, FileTypeFilter::All);
    assert!(h.query_by_role_and_label(Role::Label, "0").is_none());
    assert!(h.query_by_label("README.md").is_some());
}

#[test]
fn sidebar_toggles_via_ctrl_b_and_toolbar_button() {
    let dir = workspace(&[("users.http", "GET https://api.test/users\n")]);
    let mut h = harness(dir.path());

    assert!(h.state().prefs.sidebar_open);
    assert!(h.query_by_label("users.http").is_some());

    // Ctrl+B collapses the sidebar.
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::B);
    h.run_steps(3);
    assert!(!h.state().prefs.sidebar_open);
    assert!(h.query_by_label("users.http").is_none());

    // Toolbar icon button reopens it.
    click(&mut h, "Toggle sidebar");
    assert!(h.state().prefs.sidebar_open);
    assert!(h.query_by_label("users.http").is_some());
}

#[test]
fn main_menu_dropdown_and_toolbar_controls_align_and_dispatch_actions() {
    let dir = workspace(&[
        ("api.http", "### Ping\nGET https://example.test/ping\n"),
        ("env/dev.env", "baseUrl=https://dev.test\n"),
        ("env/prod.env", "baseUrl=https://prod.test\n"),
    ]);
    let mut h = harness(dir.path());

    // All primary toolbar items share a crisp height and sit left-to-right without overlap.
    assert!(
        h.query_by_label("Send").is_none(),
        "top toolbar should not render a Send button"
    );
    let menu_rect = h.get_by_label("Main menu").rect();
    let sidebar_rect = h.get_by_label("Toggle sidebar").rect();
    let save_rect = h.get_by_label("Save").rect();
    let env_rect = h.get_by_label("Environment").rect();
    let vars_rect = h.get_by_label("Variables").rect();
    let scripts_rect = h.get_by_label("Scripts").rect();
    let find_rect = h.get_by_label("Find…").rect();
    let light_rect = h.get_by_label("Light").rect();
    let dark_rect = h.get_by_label("Dark").rect();
    for (name, rect) in [
        ("Main menu", menu_rect),
        ("Toggle sidebar", sidebar_rect),
        ("Save", save_rect),
        ("Environment", env_rect),
        ("Variables", vars_rect),
        ("Scripts", scripts_rect),
        ("Find…", find_rect),
    ] {
        assert!(
            (rect.height() - 26.0).abs() <= 1.0,
            "{name} should match the 26px toolbar grid: {rect:?}"
        );
    }
    assert!(
        sidebar_rect.max.x < menu_rect.min.x
            && menu_rect.max.x < save_rect.min.x
            && save_rect.max.x < env_rect.min.x
            && env_rect.max.x < vars_rect.min.x
            && vars_rect.max.x < scripts_rect.min.x
            && scripts_rect.max.x < find_rect.min.x
            && find_rect.max.x < light_rect.min.x
            && light_rect.max.x < dark_rect.min.x
            && dark_rect.max.x <= 1000.0,
        "toolbar items should lay out left-to-right inside 1000px: sidebar={sidebar_rect:?}, menu={menu_rect:?}, save={save_rect:?}, env={env_rect:?}, vars={vars_rect:?}, scripts={scripts_rect:?}, find={find_rect:?}, light={light_rect:?}, dark={dark_rect:?}"
    );

    // Main menu dropdown opens on click, shows grouped items + version footer, and toggles View actions.
    click(&mut h, "Main menu");
    assert!(h.query_by_label("Open folder…").is_some());
    assert!(h.query_by_label("Open path…").is_some());
    assert!(h.query_by_label("Import OpenAPI…").is_some());
    assert!(h.query_by_label("Import cURL…").is_some());
    assert!(h.query_by_label("Hide sidebar").is_some());
    assert!(h.query_by_label("Vertical split").is_some());
    assert!(h.query_by_label("Light theme").is_some());
    assert!(
        h.query_by_label(&format!("v{}", env!("CARGO_PKG_VERSION")))
            .is_some()
    );

    // Clicking a menu item performs the action and closes the dropdown.
    click(&mut h, "Hide sidebar");
    assert!(!h.state().prefs.sidebar_open);
    assert!(h.query_by_label("Open folder…").is_none());

    click(&mut h, "Main menu");
    click(&mut h, "Show sidebar");
    assert!(h.state().prefs.sidebar_open);

    click(&mut h, "Main menu");
    click(&mut h, "Vertical split");
    assert_eq!(h.state().prefs.split, SplitDirection::Vertical);

    click(&mut h, "Main menu");
    click(&mut h, "Light theme");
    assert!(!h.state().prefs.dark);
    // Toolbar theme button updates to Dark and toggles back cleanly.
    click(&mut h, "Dark");
    assert!(h.state().prefs.dark);

    // Open path… modal launches from the Main menu dropdown.
    click(&mut h, "Main menu");
    click(&mut h, "Open path…");
    assert!(h.state().has_open_path_modal());
    click(&mut h, "Cancel");
    assert!(!h.state().has_open_path_modal());

    // Quick-find pill in the toolbar opens the fuzzy file finder.
    click(&mut h, "Find…");
    assert!(h.state().finder().is_some());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().finder().is_none());

    // Custom Environment dropdown switches between environments and None.
    assert_eq!(h.state().workspace.selected_environment(), None);
    click(&mut h, "Environment");
    assert!(h.query_by_label("None").is_some());
    assert!(h.query_by_label("dev").is_some());
    assert!(h.query_by_label("prod").is_some());
    click(&mut h, "dev");
    assert_eq!(
        h.state().workspace.selected_environment(),
        Some(Path::new("env/dev.env"))
    );
    assert!(
        h.query_by_label("prod").is_none(),
        "env dropdown should close after selection"
    );

    click(&mut h, "Environment");
    click(&mut h, "None");
    assert_eq!(h.state().workspace.selected_environment(), None);

    // Quick-save toolbar button saves dirty changes cleanly.
    click(&mut h, "api.http");
    h.event(egui::Event::Text("/v2".into()));
    h.run_steps(3);
    assert!(h.state().workspace.buffer().unwrap().is_dirty());
    click(&mut h, "Save");
    assert!(!h.state().workspace.buffer().unwrap().is_dirty());
    assert!(
        fs::read_to_string(dir.path().join("api.http"))
            .unwrap()
            .contains("/ping/v2")
    );
}

#[test]
fn persists_ui_preferences_across_restarts() {
    let dir = workspace(&[("api.http", "### Ping\nGET https://api.test/ping\n")]);
    let state_dir = tempfile::tempdir().unwrap();
    let state_path = state_dir.path().join("state.json");

    {
        let mut h = harness_with_state(Some(dir.path()), Some(&state_path));
        click(&mut h, "api.http");
        // Toggle theme -> Light, split -> Vertical, sidebar -> Hidden, editor mode -> Raw.
        click(&mut h, "Light");
        click(&mut h, "Vertical");
        click(&mut h, "Raw");
        click(&mut h, "Toggle sidebar");
        assert!(!h.state().prefs.dark);
        assert_eq!(h.state().prefs.split, SplitDirection::Vertical);
        assert!(!h.state().prefs.sidebar_open);
        assert_eq!(h.state().prefs.editor_mode, EditorViewMode::Raw);
    }

    // Restart with the same state.json: all 4 preferences are restored.
    let h = harness_with_state(Some(dir.path()), Some(&state_path));
    assert!(!h.state().prefs.dark);
    assert_eq!(h.state().prefs.split, SplitDirection::Vertical);
    assert!(!h.state().prefs.sidebar_open);
    assert_eq!(h.state().prefs.editor_mode, EditorViewMode::Raw);
}

#[test]
fn compact_toolbar_fits_at_720px_and_cached_popover_closes_on_outside_click() {
    let server = TestServer::start(200, "application/json", r#"{"tok":"1"}"#).unwrap();
    let dir = workspace(&[
        (
            "nested/very-long-workspace-name/auth.http",
            &format!("### Login\n# @name auth\nGET {}/login\n", server.url),
        ),
        (
            "nested/very-long-workspace-name/env/production-environment.env",
            "host=example.test\n",
        ),
    ]);
    let root = dir.path().join("nested/very-long-workspace-name");
    let mut h = Harness::builder()
        .with_size([720.0, 460.0])
        .with_max_steps(60)
        .build_eframe(move |cc| {
            let mut app = ReqDeckApp::new(Some(root));
            app.init_context(&cc.egui_ctx);
            app
        });
    h.run_steps(4);

    // Select environment and run named request so Session (1) appears in the toolbar.
    click(&mut h, "Environment");
    click(&mut h, "production-environment");
    click(&mut h, "auth.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = server.received();

    // Every toolbar control must fit cleanly inside 720px without overlapping.
    let scripts_rect = h.get_by_label("Scripts").rect();
    let find_rect = h.get_by_label("Find…").rect();
    let session_rect = h.get_by_label("Session (1)").rect();
    let root_label = h.state().workspace.root().unwrap().display().to_string();
    let chip_rect = h.get_by_label(&root_label).rect();
    let dark_rect = h.get_by_label("Dark").rect();
    assert!(
        scripts_rect.max.x < find_rect.min.x
            && find_rect.max.x < session_rect.min.x
            && session_rect.max.x < dark_rect.min.x
            && dark_rect.max.x <= 720.0,
        "compact 720px toolbar must not overflow or overlap: scripts={scripts_rect:?}, find={find_rect:?}, session={session_rect:?}, dark={dark_rect:?}"
    );
    assert!(
        chip_rect.min.y > session_rect.max.y,
        "workspace switcher should live inside the sidebar below the toolbar: ws={chip_rect:?}, session={session_rect:?}"
    );

    // Open anchored Session (1) popover -> verify it sits below Session (1) button and closes on outside click.
    click(&mut h, "Session (1)");
    let entry_rect = h.get_by_label("auth.http#auth").rect();
    assert!(
        entry_rect.min.y >= session_rect.max.y,
        "session popover should anchor below toolbar button: btn={session_rect:?}, entry={entry_rect:?}"
    );

    // Click outside the popover (near bottom-right corner) -> popover dismisses!
    let outside = egui::pos2(700.0, 430.0);
    h.input_mut()
        .events
        .push(egui::Event::PointerMoved(outside));
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: outside,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(1);
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: outside,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(3);
    assert!(
        h.query_by_label("auth.http#auth").is_none(),
        "clicking outside should dismiss the anchored Cached popover"
    );
}

#[test]
fn variables_inspector_shows_layers_overrides_masks_secrets_filters_and_unsets_session_vars() {
    use reqdeck_core::script::OverlayOp;

    let dir = workspace(&[
        (
            "env/dev.env",
            "baseUrl=https://dev.test\nshared=from-env\napi_token=super-secret-env-tok\n",
        ),
        (
            "api.http",
            "@shared = from-file\n@userId = 42\n\n### Get\nGET {{baseUrl}}/users/{{userId}}\n",
        ),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "Environment");
    click(&mut h, "dev");
    click(&mut h, "api.http");

    // Seed session overlay vars (one overriding both File & Env, one secret-named).
    {
        let app = h.state_mut();
        let root = app.workspace.root().unwrap().to_path_buf();
        let generation = app.workspace.session_generation();
        app.workspace
            .apply_script_overlay_in_session(
                generation,
                &root,
                &[
                    OverlayOp::Set {
                        name: "shared".into(),
                        value: "from-session".into(),
                    },
                    OverlayOp::Set {
                        name: "session_secret".into(),
                        value: "super-secret-session-val".into(),
                    },
                ],
            )
            .unwrap();
    }
    h.run_steps(2);

    // Open the Variables Inspector popover.
    click(&mut h, "Variables");
    assert!(
        h.query_by_label("Precedence: Session › File @var › Environment")
            .is_some()
    );
    assert!(h.query_by_label("from-session").is_some());
    assert!(
        h.query_by_label("Overrides File @var, env/dev.env")
            .is_some()
    );
    assert!(h.query_by_label("https://dev.test").is_some());
    assert!(h.query_by_label("42").is_some());
    // Secret values from both Env and Session must never appear in plaintext.
    assert!(h.query_by_label("super-secret-env-tok").is_none());
    assert!(h.query_by_label("super-secret-session-val").is_none());
    assert_eq!(h.query_all_by_label("••••••  masked").count(), 2);

    // Filter by File layer -> only file-winning `userId` remains.
    h.get_by_role_and_label(Role::Button, "File").click();
    h.run_steps(3);
    assert!(h.query_by_label("42").is_some());
    assert!(h.query_by_label("from-session").is_none());
    assert!(h.query_by_label("https://dev.test").is_none());

    // Filter by Env layer -> `baseUrl` and `api_token` appear, `userId` hidden.
    h.get_by_role_and_label(Role::Button, "Env").click();
    h.run_steps(3);
    assert!(h.query_by_label("https://dev.test").is_some());
    assert!(h.query_by_label("42").is_none());

    // Switch back to All inside the Variables popover and remove the session override on `shared` -> falls back to File @var.
    let all_buttons: Vec<_> = h.get_all_by_role_and_label(Role::Button, "All").collect();
    all_buttons
        .iter()
        .max_by_key(|node| node.rect().min.x.to_bits())
        .expect("Variables inspector All chip should exist")
        .click();
    h.run_steps(3);
    assert!(h.query_by_label("from-session").is_some());
    click(&mut h, "Remove shared");
    assert!(h.query_by_label("from-session").is_none());
    assert!(h.query_by_label("from-file").is_some());
    assert!(h.query_by_label("Overrides env/dev.env").is_some());
}
