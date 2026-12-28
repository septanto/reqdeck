use super::*;

fn last_copied_text(h: &Harness<'_, ReqDeckApp>) -> Option<String> {
    h.output()
        .platform_output
        .commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        })
}

fn popup_item_capture_copy(h: &mut Harness<'_, ReqDeckApp>, label: &str) -> Option<String> {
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
    let mut captured = None;
    for _ in 0..4 {
        h.step();
        if let Some(text) = last_copied_text(h) {
            captured = Some(text);
        }
    }
    captured
}

fn context_menu_capture_copy(
    h: &mut Harness<'_, ReqDeckApp>,
    target: &str,
    item: &str,
) -> Option<String> {
    let matches: Vec<_> = h.get_all_by_label(target).collect();
    let node = *matches
        .iter()
        .min_by_key(|node| node.rect().min.x.to_bits())
        .expect("context menu target should exist");
    node.click_secondary();
    h.run_steps(4);
    popup_item_capture_copy(h, item)
}

#[test]
fn import_curl_appends_to_active_http_file_and_expands_new_card() {
    let dir = workspace(&[(
        "api.http",
        "### Existing\nGET https://example.test/health\n",
    )]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");

    click(&mut h, "Request actions");
    click(&mut h, "Import cURL…");
    assert!(h.state().curl_import_dialog().is_some());
    h.event(egui::Event::Text(
        "curl -X POST https://api.example.test/users -H 'Content-Type: application/json' --data-raw '{\"name\":\"Ada\"}'"
            .into(),
    ));
    h.run_steps(3);
    assert!(h.state().curl_import_dialog().unwrap().can_import());

    click(&mut h, "Import");
    assert!(h.state().curl_import_dialog().is_none());
    assert!(
        h.state()
            .status
            .contains("Imported cURL request into api.http"),
        "status: {}",
        h.state().status
    );
    let buffer = h.state().workspace.buffer().unwrap();
    assert!(buffer.is_dirty());
    assert!(
        buffer
            .text()
            .contains("### POST /users\nPOST https://api.example.test/users")
    );
    assert!(buffer.text().contains("\"name\": \"Ada\""));
    assert_eq!(h.state().cards.active_block(Path::new("api.http")), Some(1));
}

#[test]
fn import_curl_creates_new_http_file_and_rejects_collisions() {
    let dir = workspace(&[("existing.http", "GET https://example.test\n")]);
    let mut h = harness(dir.path());

    click(&mut h, "Main menu");
    click(&mut h, "Import cURL…");
    assert!(h.state().curl_import_dialog().is_some());
    assert!(h.state().curl_import_dialog().unwrap().create_new_file);

    h.event(egui::Event::Text(
        "curl https://api.example.test/pets".into(),
    ));
    h.run_steps(3);
    let dialog = h.state().curl_import_dialog().unwrap();
    assert_eq!(dialog.new_file_path, "pets.http");
    assert!(dialog.can_import());

    // Enter a colliding filename -> Import disabled with validation error.
    let path_inputs: Vec<_> = h.get_all_by_role(Role::TextInput).collect();
    let file_path_input = *path_inputs
        .iter()
        .max_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y))
        .unwrap();
    file_path_input.click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("existing.http".into()));
    h.run_steps(3);
    assert!(
        h.state()
            .curl_import_dialog()
            .unwrap()
            .path_error()
            .is_some()
    );
    assert!(!h.state().curl_import_dialog().unwrap().can_import());

    // Fix filename to a new nested path -> creates file and opens it.
    let path_inputs: Vec<_> = h.get_all_by_role(Role::TextInput).collect();
    let file_path_input = *path_inputs
        .iter()
        .max_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y))
        .unwrap();
    file_path_input.click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("pets/list.http".into()));
    h.run_steps(3);
    assert!(h.state().curl_import_dialog().unwrap().can_import());

    click(&mut h, "Import");
    assert!(h.state().curl_import_dialog().is_none());
    assert!(dir.path().join("pets/list.http").is_file());
    assert_eq!(
        h.state().workspace.buffer().unwrap().path(),
        Path::new("pets/list.http")
    );
}

#[test]
fn export_curl_from_card_and_raw_modes_reports_secret_notice() {
    let dir = workspace(&[
        (
            "env/dev.env",
            "baseUrl=https://api.example.test\napi_token=shh-secret-value\n",
        ),
        (
            "api.http",
            "### Public\nGET {{baseUrl}}/public\n\n### Secret\nGET {{baseUrl}}/me\nAuthorization: Bearer {{api_token}}\n",
        ),
    ]);
    let mut h = harness(dir.path());
    h.state_mut()
        .workspace
        .set_environment(Some(PathBuf::from("env/dev.env")))
        .unwrap();
    click(&mut h, "api.http");

    // 1. Card header Copy as cURL button -> template mode preserves {{baseUrl}}.
    let mut copy_btns: Vec<_> = h.get_all_by_label("Copy as cURL").collect();
    copy_btns.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    copy_btns[0].click();
    h.run_steps(3);
    let copied =
        popup_item_capture_copy(&mut h, "Copy as cURL").expect("expected CopyText command");
    assert_eq!(copied, "curl '{{baseUrl}}/public'");
    assert_eq!(h.state().status, "Copied as cURL");

    // 2. Card header Copy as cURL -> resolved non-secret omits secret notice.
    let mut copy_btns: Vec<_> = h.get_all_by_label("Copy as cURL").collect();
    copy_btns.sort_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y));
    copy_btns[0].click();
    h.run_steps(3);
    let copied = popup_item_capture_copy(&mut h, "Copy as cURL (resolved)")
        .expect("expected CopyText command");
    assert_eq!(copied, "curl 'https://api.example.test/public'");
    assert_eq!(h.state().status, "Copied as cURL (resolved)");

    // 3. Card right-click context menu on Secret card -> resolved includes secret notice.
    let copied = context_menu_capture_copy(&mut h, "Secret", "Copy as cURL (resolved)")
        .expect("expected CopyText command");
    assert!(copied.contains("https://api.example.test/me"), "{copied}");
    assert!(
        copied.contains("Authorization: Bearer shh-secret-value"),
        "{copied}"
    );
    assert_eq!(
        h.state().status,
        "Copied as cURL (resolved · contains secret values)"
    );

    // 4. Raw mode header cURL dropdown -> Copy as cURL works on block under cursor.
    click(&mut h, "Raw");
    {
        let app = h.state_mut();
        let buffer = app.workspace.buffer().unwrap();
        let path = buffer.path().to_path_buf();
        let secret_offset = buffer.text().find("GET {{baseUrl}}/me").unwrap();
        let secret_char =
            reqdeck_core::code_editor::byte_to_char_index(buffer.text(), secret_offset);
        app.workspace.set_cursor_index(secret_char);
        if let Some(ed) = app.code_editors.get_mut(&path) {
            ed.selection = reqdeck_core::code_editor::Selection::collapsed(secret_offset);
        }
    }
    h.run_steps(2);
    click(&mut h, "Raw actions");
    let copied =
        popup_item_capture_copy(&mut h, "Copy as cURL").expect("expected CopyText command");
    assert!(copied.contains("{{baseUrl}}/me"), "{copied}");
    assert_eq!(h.state().status, "Copied as cURL");
}

#[test]
fn import_curl_keeps_preview_and_allows_retry_after_create_error() {
    let dir = workspace(&[("existing.http", "GET https://example.test\n")]);
    let mut h = harness(dir.path());

    click(&mut h, "Main menu");
    click(&mut h, "Import cURL…");
    h.event(egui::Event::Text(
        "curl https://api.example.test/orders".into(),
    ));
    h.run_steps(3);
    assert_eq!(
        h.state().curl_import_dialog().unwrap().new_file_path,
        "orders.http"
    );
    assert!(h.state().curl_import_dialog().unwrap().can_import());

    // Simulate a TOCTOU collision created on disk right before clicking Import.
    std::fs::write(dir.path().join("orders.http"), "GET https://race.test\n").unwrap();
    click(&mut h, "Import");

    let dialog = h
        .state()
        .curl_import_dialog()
        .expect("dialog should remain open on error");
    assert!(dialog.error.is_some(), "expected create error");
    assert!(
        dialog.path_error().is_some(),
        "expected path to be revalidated on error"
    );

    // Fix the destination path and retry without re-pasting the cURL command.
    let path_inputs: Vec<_> = h.get_all_by_role(Role::TextInput).collect();
    let file_path_input = *path_inputs
        .iter()
        .max_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y))
        .unwrap();
    file_path_input.click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("orders-new.http".into()));
    h.run_steps(3);
    assert!(h.state().curl_import_dialog().unwrap().can_import());

    click(&mut h, "Import");
    assert!(h.state().curl_import_dialog().is_none());
    assert!(dir.path().join("orders-new.http").is_file());
    assert!(
        std::fs::read_to_string(dir.path().join("orders-new.http"))
            .unwrap()
            .contains("https://api.example.test/orders")
    );
}
