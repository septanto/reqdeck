use super::*;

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
fn ctrl_p_searches_and_jumps_to_request_across_files_in_cards_mode() {
    let dir = workspace(&[
        ("a.http", "### Ping\nGET https://example.test/ping\n"),
        (
            "api/users.http",
            "### List users\nGET {{baseUrl}}/users\n\n### Delete user\n# @name deleteUser\nDELETE {{baseUrl}}/users/42\n",
        ),
    ]);
    let mut h = harness(dir.path());
    h.state_mut().open_file(Path::new("a.http")).unwrap();
    h.state_mut()
        .workspace
        .buffer_mut()
        .unwrap()
        .edit_text(|t| *t = "### Ping edited\nGET https://example.test/ping\n".into());
    h.run_steps(2);

    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::P);
    h.run_steps(3);
    assert!(h.state().finder().is_some());

    h.event(egui::Event::Text("delete users".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);

    let state = h.state();
    assert!(state.finder().is_none());
    assert_eq!(
        fs::read_to_string(dir.path().join("a.http")).unwrap(),
        "### Ping edited\nGET https://example.test/ping\n"
    );
    let buffer = state.workspace.buffer().unwrap();
    assert_eq!(buffer.path(), Path::new("api/users.http"));
    assert_eq!(
        state.cards.active_block(Path::new("api/users.http")),
        Some(1)
    );
    assert!(state.status.contains("Jumped to Delete user"));
}

#[test]
fn ctrl_p_jumps_to_request_by_at_name_in_raw_mode() {
    let users_http = "### List users\nGET {{baseUrl}}/users\n\n### Create user\n# @name createUser\nPOST {{baseUrl}}/users\n";
    let dir = workspace(&[
        ("a.http", "### Ping\nGET https://example.test/ping\n"),
        ("api/users.http", users_http),
    ]);
    let mut h = harness(dir.path());
    h.state_mut().prefs.editor_mode = crate::cards::EditorViewMode::Raw;
    h.state_mut().open_file(Path::new("a.http")).unwrap();
    h.run_steps(2);

    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::P);
    h.run_steps(3);
    h.event(egui::Event::Text("@createUser".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);

    let state = h.state();
    assert!(state.finder().is_none());
    assert_eq!(state.prefs.editor_mode, crate::cards::EditorViewMode::Raw);
    assert_eq!(
        state.workspace.buffer().unwrap().path(),
        Path::new("api/users.http")
    );
    let expected_char = users_http.find("### Create user").unwrap();
    assert_eq!(state.workspace.cursor_index(), expected_char);
    assert!(state.pending_raw_jump.is_none());
}

#[test]
fn ctrl_p_indexes_unsaved_buffer_edits_and_supports_scope_tabs() {
    use reqdeck_core::finder::FinderScope;

    let dir = workspace(&[
        ("a.http", "### Old\nGET https://example.test/old\n"),
        ("notes.md", "# Notes\n"),
    ]);
    let mut h = harness(dir.path());
    h.state_mut().open_file(Path::new("a.http")).unwrap();
    // Unsaved edit adds a brand new request block.
    h.state_mut().workspace.buffer_mut().unwrap().edit_text(|t| {
        *t = "### Old\nGET https://example.test/old\n\n### Fresh endpoint\nPOST {{baseUrl}}/fresh\n".into();
    });
    h.run_steps(2);

    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::P);
    h.run_steps(3);
    assert_eq!(h.state().finder().unwrap().scope(), FinderScope::All);

    // Click Requests scope tab, then search for the unsaved request.
    click(&mut h, "Requests");
    assert_eq!(h.state().finder().unwrap().scope(), FinderScope::Requests);

    h.event(egui::Event::Text("fresh".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);

    let state = h.state();
    assert!(state.finder().is_none());
    assert_eq!(state.cards.active_block(Path::new("a.http")), Some(1));
    assert!(state.status.contains("Jumped to Fresh endpoint"));

    // Reopen and verify Tab cycles All -> Requests -> Files.
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::P);
    h.run_steps(3);
    assert_eq!(h.state().finder().unwrap().scope(), FinderScope::All);
    h.key_press(egui::Key::Tab);
    h.run_steps(2);
    assert_eq!(h.state().finder().unwrap().scope(), FinderScope::Requests);
    h.key_press(egui::Key::Tab);
    h.run_steps(2);
    assert_eq!(h.state().finder().unwrap().scope(), FinderScope::Files);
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
    click(&mut h, "Import OpenAPI…");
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
    click(&mut h, "Import OpenAPI…");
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
fn escape_closes_explorer_filter_and_open_path_modal() {
    let dir = workspace(&[
        ("auth/login.http", "POST https://api.test/login\n"),
        ("users.http", "GET https://api.test/users\n"),
    ]);
    let mut h = harness(dir.path());

    // Pressing Escape inside the always-visible Explorer search bar clears the query.
    h.get_by_role(Role::TextInput).click();
    h.run_steps(2);
    h.event(egui::Event::Text("login".into()));
    h.run_steps(3);
    assert_eq!(h.state().explorer_ui.filter_query, "login");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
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
fn fonts_modal_adjusts_ui_preset_and_editor_size_and_persists_across_restarts() {
    let dir = workspace(&[("api.http", "### Ping\nGET https://api.test/ping\n")]);
    let state_dir = tempfile::tempdir().unwrap();
    let state_path = state_dir.path().join("state.json");

    {
        let mut h = harness_with_state(Some(dir.path()), Some(&state_path));
        assert_eq!(crate::fonts::revision(&h.ctx), 1);
        assert_eq!(
            h.state().prefs.fonts.ui_font,
            reqdeck_core::state::UiFontPreset::Geist
        );
        click(&mut h, "Main menu");
        click(&mut h, "Fonts…");

        assert!(h.query_by_label("Interface font").is_some());
        assert!(h.query_by_label("Editor font").is_some());
        assert!(h.query_all_by_label("Editor size").next().is_some());

        // Switch bundled UI font preset to IBM Plex and increase editor size twice (13 -> 14).
        click(&mut h, "IBM Plex");
        assert_eq!(
            h.state().prefs.fonts.ui_font,
            reqdeck_core::state::UiFontPreset::IbmPlexSans
        );
        click(&mut h, "+");
        click(&mut h, "+");
        assert_eq!(h.state().prefs.fonts.editor_font_size, 14.0);

        let style = h.ctx.global_style();
        assert_eq!(egui::TextStyle::Monospace.resolve(&style).size, 14.0);
        assert_eq!(egui::TextStyle::Body.resolve(&style).size, 13.0);

        click(&mut h, "Done");
        assert!(h.query_by_label("Interface font").is_none());
    }

    // Restart with the same state.json: custom UI preset and editor font size are restored.
    let mut h = harness_with_state(Some(dir.path()), Some(&state_path));
    assert_eq!(
        h.state().prefs.fonts.ui_font,
        reqdeck_core::state::UiFontPreset::IbmPlexSans
    );
    assert_eq!(h.state().prefs.fonts.editor_font_size, 14.0);
    let mono_size = egui::TextStyle::Monospace
        .resolve(&h.ctx.global_style())
        .size;
    assert_eq!(mono_size, 14.0);

    // Reset defaults restores Geist and the default editor font size.
    click(&mut h, "Main menu");
    click(&mut h, "Fonts…");
    click(&mut h, "Reset defaults");
    assert_eq!(
        h.state().prefs.fonts,
        reqdeck_core::state::FontPreferences::default()
    );
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Interface font").is_none());
}

#[test]
fn missing_saved_font_surfaces_warning_on_startup_and_clears_on_reset() {
    let dir = workspace(&[("api.http", "### Ping\nGET https://api.test/ping\n")]);
    let state_dir = tempfile::tempdir().unwrap();
    let state_path = state_dir.path().join("state.json");
    {
        let mut seed = reqdeck_core::state::StateStore::with_storage_path(Some(state_path.clone()));
        let mut prefs = seed.ui_preferences().clone();
        prefs.fonts.mono_family = Some("Uninstalled Test Mono 9999".into());
        seed.set_ui_preferences(prefs);
        seed.flush().unwrap();
    }

    let mut h = harness_with_state(Some(dir.path()), Some(&state_path));
    if h.state().pending_custom_fonts {
        crate::fonts::wait_for_system_catalog(&h.ctx);
        h.run_steps(2);
    }
    assert!(!h.state().pending_custom_fonts);

    let expected = "Could not load monospace font \"Uninstalled Test Mono 9999\"; using default.";
    assert_eq!(h.state().error.as_deref(), Some(expected));

    click(&mut h, "Main menu");
    click(&mut h, "Fonts…");
    // Warning appears in both the status bar and the Fonts modal; resetting clears both.
    assert_eq!(h.query_all_by_label(expected).count(), 2);

    click(&mut h, "Reset defaults");
    assert!(h.state().error.is_none());
    assert!(h.state().font_warning.is_none());
    assert_eq!(h.query_all_by_label(expected).count(), 0);
}

fn wait_for_postman_load(h: &mut Harness<'_, ReqDeckApp>) {
    for _ in 0..600 {
        if h.state()
            .postman_import_dialog()
            .is_some_and(|dialog| !dialog.is_loading())
        {
            // Let egui::Modal settle its re-centered layout after expanding with the plan.
            h.run_steps(2);
            return;
        }
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
    panic!("timed out waiting for Postman collection loader");
}

#[test]
fn postman_import_modal_loads_collection_imports_files_opens_first_and_selects_env() {
    let dir = workspace(&[("existing.http", "GET /ping\n")]);
    let spec_dir = tempfile::tempdir().unwrap();
    let col_path = spec_dir.path().join("shop.postman_collection.json");
    fs::write(
        &col_path,
        r#"{
          "info": {
            "name": "Shop",
            "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
          },
          "variable": [
            { "key": "baseUrl", "value": "https://shop.test" },
            { "key": "authToken", "value": "do-not-leak" }
          ],
          "item": [
            {
              "name": "Catalog",
              "item": [
                {
                  "name": "List items",
                  "request": { "method": "GET", "url": "{{baseUrl}}/items" },
                  "event": [
                    { "listen": "test", "script": { "exec": ["pm.test('200', () => {});"] } }
                  ]
                }
              ]
            }
          ]
        }"#,
    )
    .unwrap();

    let mut h = harness(dir.path());
    click(&mut h, "Main menu");
    click(&mut h, "Import Postman…");
    assert!(h.state().postman_import_dialog().is_some());

    h.event(egui::Event::Text(col_path.display().to_string()));
    h.run_steps(2);
    click(&mut h, "Load");
    wait_for_postman_load(&mut h);

    {
        let dialog = h.state().postman_import_dialog().unwrap();
        assert!(dialog.can_import(), "expected valid Postman import plan");
        assert_eq!(dialog.plan().unwrap().request_count, 1);
    }

    click(&mut h, "Import");
    let state = h.state();
    assert!(state.postman_import_dialog().is_none());
    assert!(
        state.status.contains("Imported 1 request into shop/"),
        "unexpected status: {}",
        state.status
    );
    assert_eq!(
        state.workspace.buffer().unwrap().path(),
        Path::new("shop/catalog.http")
    );
    assert_eq!(
        state.workspace.selected_environment(),
        Some(Path::new("env/shop.env"))
    );
    assert!(dir.path().join("shop/catalog.http").is_file());
    assert!(dir.path().join("shop/catalog.http.js").is_file());
    let env_contents = fs::read_to_string(dir.path().join("env/shop.env")).unwrap();
    assert!(env_contents.contains("baseUrl=https://shop.test"));
    assert!(!env_contents.contains("do-not-leak"));
}

#[test]
fn finder_reports_matches_and_grows_back_after_an_empty_result() {
    let requests: String = (0..20)
        .map(|i| format!("### Item {i}\nGET {{{{baseUrl}}}}/items/{i}\n\n"))
        .collect();
    let dir = workspace(&[("api/items.http", &requests), ("notes.md", "# Notes\n")]);
    let mut h = harness(dir.path());
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::P);
    h.run_steps(3);
    assert!(h.query_by_label("22 results").is_some());
    let footer_y = h.get_by_label("Switch tab").rect().min.y;

    h.event(egui::Event::Text("zzzz".into()));
    h.run_steps(3);
    assert!(h.query_by_label("No matching files or requests").is_some());
    assert!(h.query_by_label("0 results").is_none());
    assert!(h.get_by_label("Switch tab").rect().min.y < footer_y);

    click(&mut h, "Clear search");
    let restored_y = h.get_by_label("Switch tab").rect().min.y;
    assert!(
        (restored_y - footer_y).abs() <= 1.0,
        "results should regain their full height: before={footer_y}, after={restored_y}"
    );

    h.event(egui::Event::Text("notes".into()));
    h.run_steps(3);
    assert!(h.query_by_label("1 result").is_some());
}
