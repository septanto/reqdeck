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
        .build_eframe(move |_| PostermanApp::new(Some(root)));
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

fn wait_for_response(h: &mut Harness<'_, PostermanApp>) {
    for _ in 0..600 {
        if h.state().http_worker.is_none() {
            h.run_steps(2);
            return;
        }
        h.step();
        std::thread::sleep(Duration::from_millis(8));
    }
    panic!("request never finished");
}

#[test]
fn opening_a_file_focuses_the_editor_and_autosaves_on_switch() {
    let dir = workspace(&[("a.http", "GET /a\n"), ("b.http", "GET /b\n")]);
    let mut h = harness(dir.path());
    assert!(h.state().workspace.buffer().is_none());
    click(&mut h, "a.http");
    assert_eq!(
        h.state().workspace.buffer().unwrap().path,
        Path::new("a.http")
    );
    type_into_focused_editor(&mut h, "POST /typed\n");
    click(&mut h, "b.http");
    assert_eq!(
        h.state().workspace.buffer().unwrap().path,
        Path::new("b.http")
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("a.http")).unwrap(),
        "GET /a\nPOST /typed\n"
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
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::Enter);
    wait_for_response(&mut h);
    let received = continuation_server.received();
    assert_eq!(received.method, "GET");
    assert_eq!(received.path, "/posted?q=hello&x=1");
    assert_eq!(
        received.header("user-agent"),
        Some(concat!("posterman/", env!("CARGO_PKG_VERSION")))
    );

    click(&mut h, "bare.http");
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::Enter);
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
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::Enter);
    h.run_steps(4);
    let state = h.state();
    assert!(state.http_worker.is_none(), "must not spawn a worker");
    let error_message = state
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
    assert!(h.state().file_dialog.is_none(), "no error after create");
    assert!(dir.path().join("auth/empty").is_dir());

    // Rename it by replacing the selected prefill.
    context_menu(&mut h, "empty", "Rename…");
    h.event(egui::Event::Text("auth/moved".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(h.state().file_dialog.is_none(), "no error after rename");
    assert!(dir.path().join("auth/moved").is_dir());
    assert!(!dir.path().join("auth/empty").exists());

    // Enter must never confirm deletion; the button itself does.
    context_menu(&mut h, "moved", "Delete…");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().file_dialog.is_some(), "Enter did not confirm");
    assert!(dir.path().join("auth/moved").is_dir());
    click(&mut h, "Delete permanently");
    assert!(!dir.path().join("auth/moved").exists());
    assert!(dir.path().join("auth/login.http").is_file());
}

fn context_menu(h: &mut Harness<'_, PostermanApp>, target: &str, item: &str) {
    h.get_by_label(target).click_secondary();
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
    let dialog = h.state().file_dialog.as_ref().expect("dialog stays open");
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
    let dialog = h.state().file_dialog.as_ref().expect("dialog stays open");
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
    let dialog = h.state().file_dialog.as_ref().expect("dialog stays open");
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
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::P);
    h.run_steps(3);
    assert!(h.state().finder.is_some());
    h.event(egui::Event::Text("login".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    let state = h.state();
    assert!(state.finder.is_none());
    let buffer = state.workspace.buffer().unwrap();
    assert_eq!(buffer.path, Path::new("auth/nested/login.http"));
    assert_eq!(buffer.text, "POST /login\nAuthorization: Bearer t\n");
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
    click(&mut h, "Import…");
    assert!(h.state().import_dialog.is_some());

    h.event(egui::Event::Text(spec_path.display().to_string()));
    h.run_steps(2);
    click(&mut h, "Load");

    {
        let dialog = h.state().import_dialog.as_ref().unwrap();
        assert!(dialog.can_import(), "expected valid import plan");
        assert_eq!(dialog.plan().unwrap().endpoint_count, 1);
    }

    click(&mut h, "Import");
    let state = h.state();
    assert!(state.import_dialog.is_none());
    assert!(
        state.status.contains("Imported 1 endpoint into petstore/"),
        "unexpected status: {}",
        state.status
    );
    assert_eq!(
        state.workspace.buffer().unwrap().path,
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
    click(&mut h, "Import…");
    h.event(egui::Event::Text(spec_path.display().to_string()));
    h.run_steps(2);
    click(&mut h, "Load");

    {
        let dialog = h.state().import_dialog.as_ref().unwrap();
        assert!(dialog.has_collisions());
        assert!(!dialog.can_import());
    }

    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().import_dialog.is_none());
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

    let editor_rect = h.get_by_role(Role::MultilineTextInput).rect();
    let response_rect = h.get_by_label("RESPONSE").rect();
    assert!(
        editor_rect.center().y < response_rect.min.y,
        "horizontal split should place request above response: editor={editor_rect:?}, response={response_rect:?}"
    );

    click(&mut h, "Vertical");
    assert_eq!(h.state().split, SplitDirection::Vertical);

    let editor_rect = h.get_by_role(Role::MultilineTextInput).rect();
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

    let editor_rect = h.get_by_role(Role::MultilineTextInput).rect();
    let response_rect = h.get_by_label("RESPONSE").rect();
    assert!(
        editor_rect.center().y < response_rect.min.y,
        "switching back to horizontal should place request above response: editor={editor_rect:?}, response={response_rect:?}"
    );
}
