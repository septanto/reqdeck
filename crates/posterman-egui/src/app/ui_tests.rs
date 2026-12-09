//! Full-UI click-through tests over a headless eframe harness. Loopback servers
//! only; folder flows use the same context menus as a mouse user.

use super::*;
use eframe::egui;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use posterman_core::test_support::TestServer;
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

fn write_file(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn workspace(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (relative, text) in files {
        write_file(dir.path(), relative, text);
    }
    dir
}

fn harness(root: &Path) -> Harness<'static, PostermanApp> {
    let root = root.to_path_buf();
    let mut harness = Harness::builder()
        .with_size([1000.0, 700.0])
        .with_max_steps(60)
        .build_eframe(move |cc| {
            crate::icons::install(&cc.egui_ctx);
            PostermanApp::new(Some(root))
        });
    harness.run_steps(3);
    harness
}

fn click(h: &mut Harness<'_, PostermanApp>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

/// Context-menu items share labels with the toolbar buttons above the panels.
/// The popup opens near the click point, so keep only matches below the toolbar.
fn popup_item(h: &mut Harness<'_, PostermanApp>, label: &str) {
    // Toolbar buttons share labels with menu items and are painted first, so the
    // popup entries come later in the accesskit tree. The popup also opens below
    // the toolbar; keep the lowest entry as the menu item.
    let matches: Vec<_> = h.get_all_by_label(label).collect();
    let item = *matches
        .iter()
        .max_by_key(|node| node.rect().min.y.to_bits())
        .expect("popup item should exist");
    let duplicates = matches
        .iter()
        .filter(|node| node.rect().min.y == item.rect().min.y)
        .count();
    assert_eq!(duplicates, 1, "{item:?} matched twice");
    item.click();
    h.run_steps(4);
}

fn type_into_focused_editor(h: &mut Harness<'_, PostermanApp>, text: &str) {
    h.get_by_role(Role::MultilineTextInput).click();
    h.run_steps(2);
    h.event(egui::Event::Text(text.into()));
    h.run_steps(2);
}

fn wait_for_import_load(h: &mut Harness<'_, PostermanApp>) {
    for _ in 0..600 {
        if h.state()
            .import_dialog()
            .is_none_or(|dialog| !dialog.is_loading())
        {
            h.run_steps(2);
            return;
        }
        h.step();
        std::thread::sleep(Duration::from_millis(8));
    }
    panic!("OpenAPI import loader never finished");
}

fn wait_for_response(h: &mut Harness<'_, PostermanApp>) {
    for _ in 0..600 {
        if h.state().session.http_worker.is_none() {
            h.run_steps(2);
            return;
        }
        h.step();
        std::thread::sleep(Duration::from_millis(8));
    }
    panic!("request never finished");
}

/// Loopback server that replies once after `delay`, so a request is still in flight
/// while the test navigates or switches context. Join the handle after the request
/// resolves.
fn slow_server(
    delay: Duration,
    content_type: &'static str,
    body: &'static str,
) -> (String, std::thread::JoinHandle<()>) {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                break;
            }
        }
        std::thread::sleep(delay);
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let mut stream = stream;
        stream.write_all(reply.as_bytes()).unwrap();
    });
    (url, handle)
}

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
        Some(concat!("posterman/", env!("CARGO_PKG_VERSION")))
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
fn folders_are_created_renamed_and_deleted_through_context_menus() {
    let dir = workspace(&[("auth/login.http", "GET /login\n")]);
    let mut h = harness(dir.path());

    // Create one folder in an existing parent, replacing the prefill.
    context_menu(&mut h, "auth", "New folder here…");
    h.event(egui::Event::Text("auth/empty".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(h.state().file_dialog().is_none(), "no error after create");
    assert!(dir.path().join("auth/empty").is_dir());

    // Rename it by replacing the selected prefill.
    context_menu(&mut h, "empty", "Rename…");
    h.event(egui::Event::Text("auth/moved".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(h.state().file_dialog().is_none(), "no error after rename");
    assert!(dir.path().join("auth/moved").is_dir());
    assert!(!dir.path().join("auth/empty").exists());

    // Enter must never confirm deletion; the button itself does.
    context_menu(&mut h, "moved", "Delete…");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().file_dialog().is_some(), "Enter did not confirm");
    assert!(dir.path().join("auth/moved").is_dir());
    click(&mut h, "Delete permanently");
    assert!(!dir.path().join("auth/moved").exists());
    assert!(dir.path().join("auth/login.http").is_file());
}

fn context_menu(h: &mut Harness<'_, PostermanApp>, target: &str, item: &str) {
    let matches: Vec<_> = h.get_all_by_label(target).collect();
    let node = *matches
        .iter()
        .min_by_key(|node| node.rect().min.x.to_bits())
        .expect("context menu target should exist");
    node.click_secondary();
    h.run_steps(4);
    popup_item(h, item);
}

#[test]
fn deleting_a_folder_refused_when_it_changed_since_the_dialog_opened() {
    let dir = workspace(&[("auth/login.http", "GET /login\n")]);
    let mut h = harness(dir.path());
    context_menu(&mut h, "auth", "New folder here…");
    h.event(egui::Event::Text("auth/empty".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(dir.path().join("auth/empty").is_dir());

    // Take a delete confirmation, then let the folder change on disk first.
    context_menu(&mut h, "empty", "Delete…");
    write_file(dir.path(), "auth/empty/late.http", "GET /late\n");
    click(&mut h, "Delete permanently");
    let dialog = h.state().file_dialog().expect("dialog stays open");
    assert!(
        dialog
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("changed since the dialog opened"),
        "got {:?}",
        dialog.error
    );
    assert!(dir.path().join("auth/empty/late.http").is_file());
}

#[test]
fn rename_dialog_rejects_a_collision_and_keeps_the_dialog_open() {
    let dir = workspace(&[("a/one.http", "GET /a\n"), ("b/two.http", "GET /b\n")]);
    let mut h = harness(dir.path());
    context_menu(&mut h, "a", "Rename…");
    h.event(egui::Event::Text("b".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    let dialog = h.state().file_dialog().expect("dialog stays open");
    assert!(
        dialog
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("already exists"),
        "got {:?}",
        dialog.error
    );
    assert!(dir.path().join("a/one.http").is_file());
    assert!(dir.path().join("b/two.http").is_file());
}

#[cfg(unix)]
#[test]
fn rename_dialog_rejects_paths_through_a_symlink() {
    let dir = workspace(&[("auth/one.http", "GET /a\n")]);
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();
    let mut h = harness(dir.path());
    context_menu(&mut h, "auth", "Rename…");
    h.event(egui::Event::Text("escape/nested".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    let dialog = h.state().file_dialog().expect("dialog stays open");
    let error_message = dialog.error.as_deref().unwrap_or_default();
    assert!(error_message.contains("symlink"), "got {error_message:?}");
    assert!(!outside.path().join("nested").exists());
    assert!(dir.path().join("auth/one.http").is_file());
    assert!(dir.path().join("auth").is_dir());
}

#[test]
fn ctrl_p_opens_a_file_by_fuzzy_query() {
    let dir = workspace(&[(
        "auth/nested/login.http",
        "POST /login\nAuthorization: Bearer t\n",
    )]);
    let mut h = harness(dir.path());
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::P);
    h.run_steps(3);
    assert!(h.state().finder().is_some());
    h.event(egui::Event::Text("login".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    let state = h.state();
    assert!(state.finder().is_none());
    let buffer = state.workspace.buffer().unwrap();
    assert_eq!(buffer.path(), Path::new("auth/nested/login.http"));
    assert_eq!(buffer.text(), "POST /login\nAuthorization: Bearer t\n");
}

#[test]
fn import_modal_loads_spec_imports_files_opens_first_and_selects_env() {
    let dir = workspace(&[("existing.http", "GET /ping\n")]);
    let spec_dir = tempfile::tempdir().unwrap();
    let spec_path = spec_dir.path().join("petstore.yaml");
    fs::write(
        &spec_path,
        r#"openapi: 3.0.3
info:
  title: Petstore
  version: 1.0.0
servers:
  - url: https://api.petstore.test/v1
paths:
  /pets:
    get:
      tags: [Pets]
      summary: List pets
      responses:
        '200':
          description: ok
"#,
    )
    .unwrap();

    let mut h = harness(dir.path());
    click(&mut h, "Main menu");
    click(&mut h, "Import…");
    assert!(h.state().import_dialog().is_some());

    h.event(egui::Event::Text(spec_path.display().to_string()));
    h.run_steps(2);
    click(&mut h, "Load");
    wait_for_import_load(&mut h);

    {
        let dialog = h.state().import_dialog().unwrap();
        assert!(dialog.can_import(), "expected valid import plan");
        assert_eq!(dialog.plan().unwrap().endpoint_count, 1);
    }

    click(&mut h, "Import");
    let state = h.state();
    assert!(state.import_dialog().is_none());
    assert!(
        state.status.contains("Imported 1 endpoint into petstore/"),
        "unexpected status: {}",
        state.status
    );
    assert_eq!(
        state.workspace.buffer().unwrap().path(),
        Path::new("petstore/pets.http")
    );
    assert_eq!(
        state.workspace.selected_environment(),
        Some(Path::new("env/petstore.env"))
    );
    assert!(dir.path().join("petstore/pets.http").is_file());
    assert!(dir.path().join("env/petstore.env").is_file());
}

#[test]
fn import_modal_collision_disables_import_and_escape_cancels() {
    let dir = workspace(&[("petstore/pets.http", "keep me\n")]);
    let spec_dir = tempfile::tempdir().unwrap();
    let spec_path = spec_dir.path().join("petstore.yaml");
    fs::write(
        &spec_path,
        "openapi: 3.0.3\ninfo:\n  title: Petstore\n  version: 1.0.0\npaths:\n  /pets:\n    get:\n      tags: [Pets]\n      responses:\n        '200':\n          description: ok\n",
    )
    .unwrap();

    let mut h = harness(dir.path());
    click(&mut h, "Main menu");
    click(&mut h, "Import…");
    h.event(egui::Event::Text(spec_path.display().to_string()));
    h.run_steps(2);
    click(&mut h, "Load");
    wait_for_import_load(&mut h);

    {
        let dialog = h.state().import_dialog().unwrap();
        assert!(dialog.has_collisions());
        assert!(!dialog.can_import());
    }

    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().import_dialog().is_none());
    assert_eq!(
        fs::read_to_string(dir.path().join("petstore/pets.http")).unwrap(),
        "keep me\n"
    );
    assert!(!dir.path().join("env/petstore.env").exists());
}

#[test]
fn split_direction_switches_between_horizontal_and_vertical_layout() {
    let dir = workspace(&[("a.http", "GET /a\n")]);
    let mut h = harness(dir.path());
    click(&mut h, "a.http");
    assert_eq!(h.state().split, SplitDirection::Horizontal);

    let editor_rect = h.get_by_label("HEADERS").rect();
    let response_rect = h.get_by_label("RESPONSE").rect();
    assert!(
        editor_rect.center().y < response_rect.min.y,
        "horizontal split should place request above response: editor={editor_rect:?}, response={response_rect:?}"
    );

    click(&mut h, "Vertical");
    assert_eq!(h.state().split, SplitDirection::Vertical);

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
    assert_eq!(h.state().split, SplitDirection::Horizontal);

    let editor_rect = h.get_by_label("HEADERS").rect();
    let response_rect = h.get_by_label("RESPONSE").rect();
    assert!(
        editor_rect.center().y < response_rect.min.y,
        "switching back to horizontal should place request above response: editor={editor_rect:?}, response={response_rect:?}"
    );
}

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
    // Toolbar Send is at the top; card 0 Send is below it; card 1 Send is lowest.
    let mut send_buttons: Vec<_> = h.get_all_by_label("Send").collect();
    send_buttons.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    assert_eq!(send_buttons.len(), 3, "toolbar Send + 2 card Send buttons");
    send_buttons[2].click();
    h.run_steps(2);
    wait_for_response(&mut h);

    let received = second_server.received();
    assert_eq!(received.method, "POST");
    assert_eq!(received.path, "/second");
    assert_eq!(received.body, "payload\n");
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
    send_buttons[1].click();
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
    h.get_by_role(Role::TextInput).click();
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
    assert_eq!(h.state().cards.mode, EditorViewMode::Raw);
    assert_eq!(h.get_all_by_role(Role::MultilineTextInput).count(), 1);
    assert_eq!(
        h.state().workspace.buffer().unwrap().text(),
        expected_after_append
    );

    // Switch back to Cards mode: buffer is untouched and 3 cards are shown.
    click(&mut h, "Cards");
    assert_eq!(h.state().cards.mode, EditorViewMode::Cards);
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

fn harness_with_state(
    root: Option<&Path>,
    state_path: Option<&Path>,
) -> Harness<'static, PostermanApp> {
    let root = root.map(Path::to_path_buf);
    let state_path = state_path.map(Path::to_path_buf);
    let mut harness = Harness::builder()
        .with_size([1000.0, 700.0])
        .with_max_steps(60)
        .build_eframe(move |cc| {
            crate::icons::install(&cc.egui_ctx);
            PostermanApp::new_with_state_path(root, state_path)
        });
    harness.run_steps(3);
    harness
}

fn click_leftmost(h: &mut Harness<'_, PostermanApp>, label: &str) {
    let matches: Vec<_> = h.get_all_by_label(label).collect();
    let item = *matches
        .iter()
        .min_by_key(|node| node.rect().min.x.to_bits())
        .expect("leftmost matching item should exist");
    item.click();
    h.run_steps(3);
}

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
    assert!(h.query_by_label("PINNED (0)").is_none());

    // Open auth/login.http and pin the second request ("Login").
    click(&mut h, "login.http");
    let mut pin_buttons: Vec<_> = h.get_all_by_label("Pin").collect();
    pin_buttons.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    assert_eq!(pin_buttons.len(), 2);
    pin_buttons[1].click();
    h.run_steps(3);
    assert!(h.query_by_label("PINNED (1)").is_some());
    assert!(h.query_by_label("Pinned").is_some());

    // Apply a filter that hides "Login" in auth/login.http.
    h.get_by_role(Role::TextInput).click();
    h.run_steps(2);
    h.event(egui::Event::Text("health".into()));
    h.run_steps(3);
    assert!(h.query_by_label("1 / 2 shown").is_some());

    // Switch to users.http, pin "Create user", and make a dirty edit to "List users".
    click(&mut h, "users.http");
    let mut pin_buttons: Vec<_> = h.get_all_by_label("Pin").collect();
    pin_buttons.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    pin_buttons[1].click();
    h.run_steps(3);
    assert!(h.query_by_label("PINNED (2)").is_some());

    click(&mut h, "List users");
    click(&mut h, "+ Header");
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
    click_leftmost(&mut h, "×");
    assert!(h.query_by_label("PINNED (1)").is_some());
    click_leftmost(&mut h, "×");
    assert!(h.state().state.pins().is_empty());
    assert!(h.query_by_label("PINNED (1)").is_none());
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
    assert_eq!(h.state().cards.mode, EditorViewMode::Raw);
    click(&mut h, "other.http");
    assert_eq!(
        h.state().workspace.buffer().unwrap().path(),
        Path::new("other.http")
    );

    // Click the "Target" pin in the sidebar: must STAY in Raw view and move cursor to block 1.
    click_leftmost(&mut h, "Target");
    assert_eq!(h.state().cards.mode, EditorViewMode::Raw);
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
    assert_eq!(received.body, "hi\n");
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
        assert!(h.query_by_label("PINNED (1)").is_some());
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
        assert!(h.query_by_label("PINNED (1)").is_some());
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
    let _ = server.received();

    for split_label in [None, Some("Vertical")] {
        if let Some(label) = split_label {
            click(&mut h, label);
        }
        click(&mut h, "Body");
        let header_rect = h.get_by_label("RESPONSE").rect();
        let body_tab_rect = h.get_by_label("Body").rect();
        let body_rect = h.get_by_label("\"hello\": \"world\"").rect();
        assert!(
            body_rect.min.x >= header_rect.min.x + 12.0,
            "body should have horizontal card padding ({split_label:?}): header={header_rect:?}, body={body_rect:?}"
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
            crate::icons::install(&cc.egui_ctx);
            PostermanApp::new(Some(root))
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
        h.query_all_by_role(Role::TextInput).count(),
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
    let mut initial_inputs: Vec<_> = h.get_all_by_role(Role::TextInput).collect();
    initial_inputs.sort_by(|a, b| {
        a.rect()
            .min
            .y
            .total_cmp(&b.rect().min.y)
            .then_with(|| a.rect().min.x.total_cmp(&b.rect().min.x))
    });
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
    let mut inputs: Vec<_> = h.get_all_by_role(Role::TextInput).collect();
    inputs.sort_by(|a, b| {
        a.rect()
            .min
            .y
            .total_cmp(&b.rect().min.y)
            .then_with(|| a.rect().min.x.total_cmp(&b.rect().min.x))
    });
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
fn workspace_chip_keeps_name_and_offers_path_actions() {
    // A deep workspace path: the chip keeps the folder name and elides the
    // parent, while the full path stays available for actions and tooltips.
    let dir = workspace(&[("nested/deep/a.http", "GET /a\n")]);
    let nested = dir.path().join("nested/deep");
    let mut h = harness(&nested);

    let root = h.state().workspace.root().unwrap().display().to_string();
    let chip = h.get_by_label(&root).rect();
    let send = h.get_by_label("Send").rect();
    assert!(
        chip.min.x >= send.max.x,
        "workspace chip must not overlap the toolbar buttons: chip={chip:?} send={send:?}"
    );
    assert!(
        chip.max.x <= 1000.0,
        "workspace chip should stay inside the window: {chip:?}"
    );

    h.get_by_label(&root).click();
    h.run_steps(3);

    assert!(
        h.query_by_label("Copy path").is_some(),
        "clicking the workspace chip should open its actions menu"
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

    let filter_rect = h.get_by_role(Role::TextInput).rect();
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

    // Per-card Pin and Send buttons use labeled pills with generous click targets.
    let mut card_pins: Vec<_> = h.get_all_by_label("Pin").collect();
    card_pins.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    let mut sends: Vec<_> = h.get_all_by_label("Send").collect();
    sends.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    let first_title_rect = h.get_by_label("List items").rect();
    let first_pin_rect = card_pins[0].rect();
    let first_send_rect = sends[1].rect();
    assert!(
        first_pin_rect.width() >= 50.0
            && first_send_rect.width() >= 60.0
            && (first_pin_rect.height() - 26.0).abs() <= 1.0
            && (first_send_rect.height() - 26.0).abs() <= 1.0,
        "card Pin and Send should be labeled 26px-high pills: pin={first_pin_rect:?}, send={first_send_rect:?}"
    );
    assert!(
        first_title_rect.max.x < first_pin_rect.min.x
            && first_pin_rect.max.x < first_send_rect.min.x,
        "card Pin and Send icons should sit to the right of title: title={first_title_rect:?}, pin={first_pin_rect:?}, send={first_send_rect:?}"
    );

    // Escape clears a focused card filter, and empty query state offers Clear filter.
    h.get_by_role(Role::TextInput).click();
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
    let v_filter = h.get_by_role(Role::TextInput).rect();
    let v_expand = h.get_by_label("Expand all").rect();
    let v_add = h.get_by_label("+ Request").rect();
    let v_resp = h.get_by_label("RESPONSE").rect();
    assert!(
        v_filter.max.x < v_expand.min.x && v_add.max.x < v_resp.min.x,
        "vertical split action bar should stay inside request pane: filter={v_filter:?}, expand={v_expand:?}, add={v_add:?}, resp={v_resp:?}"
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

    // Collapse all folders hides all nested files and switches button to Expand all folders.
    click(&mut h, "Collapse all folders");
    assert!(h.query_by_label("login.http").is_none());
    assert!(h.query_by_label("dev.env").is_none());
    assert!(h.query_by_label("users.http").is_some());
    assert!(h.query_by_label("Expand all folders").is_some());

    // Filtering auto-expands matching branches even while folders are collapsed.
    click(&mut h, "Filter files");
    h.event(egui::Event::Text("login".into()));
    h.run_steps(3);
    assert!(h.query_by_label("login.http").is_some());
    assert!(h.query_by_label("users.http").is_none());

    // Non-matching query (including "http", which must ignore `.http` extensions) shows empty filter state;
    // Clear filter clears query, Close filter closes bar.
    click(&mut h, "Close filter");
    click(&mut h, "Filter files");
    h.event(egui::Event::Text("http".into()));
    h.run_steps(3);
    assert!(h.query_by_label("No matching files").is_some());
    assert!(h.query_by_label("users.http").is_none());
    assert!(h.query_by_label("login.http").is_none());
    click(&mut h, "Clear filter");
    assert!(h.state().explorer_ui.filter_open);
    assert!(h.state().explorer_ui.filter_query.is_empty());
    assert!(h.query_by_label("users.http").is_some());
    click(&mut h, "Close filter");
    assert!(!h.state().explorer_ui.filter_open);

    // Expand all folders restores nested files.
    click(&mut h, "Expand all folders");
    assert!(h.query_by_label("login.http").is_some());
    assert!(h.query_by_label("dev.env").is_some());

    // Header New folder… icon button creates a folder at workspace root.
    click(&mut h, "New folder…");
    h.event(egui::Event::Text("billing".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(dir.path().join("billing").is_dir());
    assert!(h.query_by_label("billing").is_some());
}

#[test]
fn sidebar_toggles_via_ctrl_b_and_toolbar_button() {
    let dir = workspace(&[("users.http", "GET https://api.test/users\n")]);
    let mut h = harness(dir.path());

    assert!(h.state().sidebar_open);
    assert!(h.query_by_label("users.http").is_some());

    // Ctrl+B collapses the sidebar.
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::B);
    h.run_steps(3);
    assert!(!h.state().sidebar_open);
    assert!(h.query_by_label("users.http").is_none());

    // Toolbar icon button reopens it.
    click(&mut h, "Toggle sidebar");
    assert!(h.state().sidebar_open);
    assert!(h.query_by_label("users.http").is_some());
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

    // Header and sub-toolbar icon buttons match Explorer's compact 22x22 geometry.
    for label in [
        "Horizontal",
        "Vertical",
        "Filter response",
        "Expand JSON",
        "Collapse JSON",
        "Word wrap",
        "Raw body",
        "Copy",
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
    click(&mut h, "Collapse JSON");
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
    click(&mut h, "Expand JSON");
    assert!(h.query_by_label("\"name\": \"Ada\",").is_some());
    assert!(h.query_by_label("\"rust\",").is_some());

    // Toggling Raw body switches to the exact received text and hides fold controls.
    click(&mut h, "Raw body");
    assert!(h.state().session.response.raw);
    assert!(h.query_by_label(payload).is_some());
    assert!(h.query_by_label("Collapse JSON").is_none());

    // Switching back restores foldable JSON.
    click(&mut h, "Raw body");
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
    click(&mut h, "Word wrap");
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
    click(&mut h, "Raw body");
    let raw_wrapped = h.get_by_label(&payload).rect();
    assert!(
        raw_wrapped.height() > 40.0 && raw_wrapped.max.x <= 1000.0,
        "wrapped raw body should wrap vertically inside the panel: {raw_wrapped:?}"
    );

    // Disabling Word wrap restores single-line JSON rows.
    click(&mut h, "Raw body");
    click(&mut h, "Word wrap");
    assert!(!h.state().session.response.word_wrap);
    let restored_rect = h.get_by_label(&row_label).rect();
    assert!(
        restored_rect.height() <= 22.0,
        "disabling word wrap should restore single-line height: {restored_rect:?}"
    );
}

#[test]
fn main_menu_dropdown_and_toolbar_controls_align_and_dispatch_actions() {
    let dir = workspace(&[
        ("api.http", "### Ping\nGET https://example.test/ping\n"),
        ("env/dev.env", "baseUrl=https://dev.test\n"),
        ("env/prod.env", "baseUrl=https://prod.test\n"),
    ]);
    let mut h = harness(dir.path());

    // All primary toolbar items share a crisp 26px height and sit left-to-right without overlap.
    let menu_rect = h.get_by_label("Main menu").rect();
    let sidebar_rect = h.get_by_label("Toggle sidebar").rect();
    let find_rect = h.get_by_label("Find…").rect();
    let save_rect = h.get_by_label("Save").rect();
    let env_rect = h.get_by_label("Environment").rect();
    let send_rect = h.get_by_label("Send").rect();
    let root = h.state().workspace.root().unwrap().display().to_string();
    let chip_rect = h.get_by_label(&root).rect();
    let theme_rect = h.get_by_label("Light").rect();
    for (name, rect) in [
        ("Main menu", menu_rect),
        ("Toggle sidebar", sidebar_rect),
        ("Find…", find_rect),
        ("Save", save_rect),
        ("Environment", env_rect),
        ("Send", send_rect),
        ("workspace chip", chip_rect),
        ("Light", theme_rect),
    ] {
        assert!(
            (rect.height() - 26.0).abs() <= 1.0,
            "{name} should match the 26px toolbar grid: {rect:?}"
        );
    }
    assert!(
        menu_rect.max.x < sidebar_rect.min.x
            && sidebar_rect.max.x < find_rect.min.x
            && find_rect.max.x < save_rect.min.x
            && save_rect.max.x < env_rect.min.x
            && env_rect.max.x < send_rect.min.x
            && send_rect.max.x < chip_rect.min.x
            && chip_rect.max.x < theme_rect.min.x
            && theme_rect.max.x <= 1000.0,
        "toolbar items should lay out left-to-right inside 1000px: menu={menu_rect:?}, find={find_rect:?}, env={env_rect:?}, send={send_rect:?}, chip={chip_rect:?}, theme={theme_rect:?}"
    );

    // Main menu dropdown opens on click, shows grouped items + version footer, and toggles View actions.
    click(&mut h, "Main menu");
    assert!(h.query_by_label("Open folder…").is_some());
    assert!(h.query_by_label("Open path…").is_some());
    assert!(h.query_by_label("Import…").is_some());
    assert!(h.query_by_label("Hide sidebar").is_some());
    assert!(h.query_by_label("Vertical split").is_some());
    assert!(h.query_by_label("Light theme").is_some());
    assert!(
        h.query_by_label(&format!("v{}", env!("CARGO_PKG_VERSION")))
            .is_some()
    );

    // Clicking a menu item performs the action and closes the dropdown.
    click(&mut h, "Hide sidebar");
    assert!(!h.state().sidebar_open);
    assert!(h.query_by_label("Open folder…").is_none());

    click(&mut h, "Main menu");
    click(&mut h, "Show sidebar");
    assert!(h.state().sidebar_open);

    click(&mut h, "Main menu");
    click(&mut h, "Vertical split");
    assert_eq!(h.state().split, SplitDirection::Vertical);

    click(&mut h, "Main menu");
    click(&mut h, "Light theme");
    assert!(!h.state().dark);
    // Toolbar theme button updates to Dark and toggles back cleanly.
    click(&mut h, "Dark");
    assert!(h.state().dark);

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
fn escape_closes_explorer_filter_and_open_path_modal() {
    let dir = workspace(&[
        ("auth/login.http", "POST https://api.test/login\n"),
        ("users.http", "GET https://api.test/users\n"),
    ]);
    let mut h = harness(dir.path());

    // Pressing Escape inside the Explorer filter bar clears and closes it.
    click(&mut h, "Filter files");
    h.event(egui::Event::Text("login".into()));
    h.run_steps(3);
    assert!(h.state().explorer_ui.filter_open);
    assert_eq!(h.state().explorer_ui.filter_query, "login");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(!h.state().explorer_ui.filter_open);
    assert!(h.state().explorer_ui.filter_query.is_empty());

    // Pressing Escape closes the Open workspace path modal.
    click(&mut h, "Main menu");
    click(&mut h, "Open path…");
    assert!(h.state().has_open_path_modal());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(!h.state().has_open_path_modal());
}

#[test]
fn card_draft_validation_feedback_survives_blur_and_shifts_on_header_delete() {
    let dir = workspace(&[(
        "req.http",
        "### Fetch\nGET https://api.test/items\nX-First: 1\nX-Second: 2\n",
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "req.http");

    // Helper to list TextInputs sorted top-to-bottom, left-to-right:
    // [0] filter, [1] URL, [2] X-First, [3] 1, [4] X-Second, [5] 2
    let sorted_inputs = |h: &Harness<'_, PostermanApp>| -> Vec<egui::Rect> {
        let mut rects: Vec<_> = h
            .get_all_by_role(Role::TextInput)
            .map(|n| n.rect())
            .collect();
        rects.sort_by(|a, b| {
            a.min
                .y
                .total_cmp(&b.min.y)
                .then_with(|| a.min.x.total_cmp(&b.min.x))
        });
        rects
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
            crate::icons::install(&cc.egui_ctx);
            PostermanApp::new(Some(root))
        });
    h.run_steps(3);
    click(&mut h, "multi.http");

    // Click title "Alpha" to expand, then immediately click far right of the header bar to collapse.
    let title_rect = h.get_by_label("Alpha").rect();
    let pin_rect = {
        let mut pins: Vec<_> = h.get_all_by_label("Pin").collect();
        pins.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
        pins[0].rect()
    };
    let empty_header_spot = egui::pos2(pin_rect.min.x - 24.0, title_rect.center().y);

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
        h.query_all_by_role(Role::TextInput).count(),
        1,
        "only card filter input should exist; rapid header collapse must not open rename"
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

    click(&mut h, "Raw body");
    assert!(h.state().session.response.raw);
    click(&mut h, "Headers");
    assert_eq!(
        h.state().session.response.tab,
        posterman_core::response::ResponseTab::Headers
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

    click(&mut h, "Raw body");
    click(&mut h, "Headers");

    // Re-running the same request preserves Headers tab and Raw body preference!
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    assert_eq!(
        h.state().session.response.tab,
        posterman_core::response::ResponseTab::Headers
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

    // Send B from its own card button while A's response is displayed. The card buttons
    // follow the toolbar Send, so the last one belongs to B.
    let mut send_buttons: Vec<_> = h.get_all_by_label("Send").collect();
    send_buttons.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    assert_eq!(send_buttons.len(), 3, "toolbar Send + 2 card Send buttons");
    send_buttons[2].click();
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
    send_buttons[2].click();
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
        assert!(!h.state().dark);
        assert_eq!(h.state().split, SplitDirection::Vertical);
        assert!(!h.state().sidebar_open);
        assert_eq!(h.state().cards.mode, EditorViewMode::Raw);
    }

    // Restart with the same state.json: all 4 preferences are restored.
    let h = harness_with_state(Some(dir.path()), Some(&state_path));
    assert!(!h.state().dark);
    assert_eq!(h.state().split, SplitDirection::Vertical);
    assert!(!h.state().sidebar_open);
    assert_eq!(h.state().cards.mode, EditorViewMode::Raw);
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
            crate::icons::install(&cc.egui_ctx);
            PostermanApp::new(Some(root))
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
    let send_rect = h
        .get_all_by_label("Send")
        .map(|n| n.rect())
        .min_by(|a, b| a.min.y.total_cmp(&b.min.y))
        .expect("toolbar Send button");
    let session_rect = h.get_by_label("Session (1)").rect();
    let root_label = h.state().workspace.root().unwrap().display().to_string();
    let chip_rect = h.get_by_label(&root_label).rect();
    let theme_rect = h.get_by_label("Light").rect();
    assert!(
        session_rect.max.x < send_rect.min.x
            && send_rect.max.x < chip_rect.min.x
            && chip_rect.max.x < theme_rect.min.x
            && theme_rect.max.x <= 720.0,
        "compact 720px toolbar must not overflow or overlap: session={session_rect:?}, send={send_rect:?}, chip={chip_rect:?}, theme={theme_rect:?}"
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
    assert!(h.state().session.response.json_selection.has_selection());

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
    assert!(!h.state().session.response.json_selection.has_selection());
}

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

#[test]
fn hovering_variable_placeholders_shows_provenance_and_masks_local_secrets() {
    let dir = workspace(&[
        (".env.local", "secret=super-secret\n"),
        (
            "api.http",
            "### Get users\n@base = https://api.test\nGET {{base}}/users\nAuthorization: Bearer {{secret}}\n",
        ),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");

    // The URL field is the second text input after the preamble editor, whose `{{base}}`
    // starts at the left.
    let mut inputs: Vec<_> = h
        .get_all_by_role(Role::TextInput)
        .map(|node| node.rect())
        .collect();
    inputs.sort_by(|a, b| {
        a.min
            .y
            .total_cmp(&b.min.y)
            .then_with(|| a.min.x.total_cmp(&b.min.x))
    });
    let url_rect = inputs[1];
    h.hover_at(egui::pos2(url_rect.min.x + 10.0, url_rect.center().y));
    h.run_steps(3);
    assert!(
        h.query_by_label("File variable · @var in this .http file")
            .is_some()
    );

    // The header value (`Bearer {{secret}}`) is the fourth input: preamble, URL, name, value.
    let value_rect = inputs[3];
    h.hover_at(egui::pos2(value_rect.min.x + 80.0, value_rect.center().y));
    h.run_steps(3);
    assert!(h.query_by_label("Local secrets · .env.local").is_some());
    assert!(h.query_by_label("••••••  masked").is_some());
    assert!(h.query_by_label("super-secret").is_none());
}

#[test]
fn hovering_variable_referencing_local_secret_masks_nested_secret_value() {
    let dir = workspace(&[
        (".env.local", "api_token=super-secret-value\n"),
        (
            "api.http",
            "### Get users\n@auth = Bearer {{api_token}}\nGET https://api.test/users\nAuthorization: {{auth}}\n",
        ),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");

    let mut inputs: Vec<_> = h
        .get_all_by_role(Role::TextInput)
        .map(|node| node.rect())
        .collect();
    inputs.sort_by(|a, b| {
        a.min
            .y
            .total_cmp(&b.min.y)
            .then_with(|| a.min.x.total_cmp(&b.min.x))
    });

    // Hover `{{auth}}` in the Authorization header value (4th input: preamble, URL, name, value).
    let value_rect = inputs[3];
    h.hover_at(egui::pos2(value_rect.min.x + 20.0, value_rect.center().y));
    h.run_steps(3);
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

    let mut inputs: Vec<_> = h.get_all_by_role(Role::TextInput).collect();
    inputs.sort_by(|a, b| {
        a.rect()
            .min
            .y
            .total_cmp(&b.rect().min.y)
            .then_with(|| a.rect().min.x.total_cmp(&b.rect().min.x))
    });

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
    let mut inputs: Vec<_> = h.get_all_by_role(Role::TextInput).collect();
    inputs.sort_by(|a, b| {
        a.rect()
            .min
            .y
            .total_cmp(&b.rect().min.y)
            .then_with(|| a.rect().min.x.total_cmp(&b.rect().min.x))
    });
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
    click(&mut h, "Collapse markup");
    assert!(h.query_by_label("<root>").is_some());
    assert!(h.query_by_label("<user id=\"1\">").is_none());
    click(&mut h, "Expand markup");
    assert!(h.query_by_label("<name>Ada</name>").is_some());

    // The raw toggle shows the exact received text without fold controls.
    click(&mut h, "Raw body");
    assert!(h.state().session.response.raw);
    assert!(h.query_by_label(payload).is_some());
    assert!(h.query_by_label("Collapse markup").is_none());
    click(&mut h, "Raw body");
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
    click(&mut h, "Raw body");
    assert!(h.state().session.response.raw);
    assert!(h.query_by_label("id,name,note").is_some());
    assert!(h.query_by_label("1,Ada,\"says \"\"hi\"\"\"").is_some());
    click(&mut h, "Raw body");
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
    click(&mut h, "Raw body");
    assert!(h.query_by_label("event: update").is_some());
    click(&mut h, "Raw body");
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
    click(&mut h, "Raw body");
    assert!(h.state().session.response.raw);
    assert!(
        h.query_by_label("Binary/non-UTF-8 body · hex preview (first 4096 bytes)")
            .is_some()
    );
    click(&mut h, "Raw body");
    assert!(h.query_by_label("PNG · 1×1").is_some());

    click(&mut h, "vector.http");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let _ = svg_server.received();

    // SVG bodies are rasterized for preview and remain readable as source in raw view.
    assert!(h.query_by_label("SVG").is_some());
    assert!(h.query_by_label("SVG · 40×20").is_some());
    click(&mut h, "Raw body");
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
    click(&mut h, "Expand JSON");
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
    let unwrapped_total = h
        .state()
        .session
        .response
        .events_heights
        .as_ref()
        .and_then(|cache| cache.prefix_y.last().copied())
        .expect("measured unwrapped sse heights");
    click(&mut h, "Word wrap");
    h.run_steps(2);
    let wrapped_total = h
        .state()
        .session
        .response
        .events_heights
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
    assert!(h.query_by_label("first⏎second").is_some());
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
