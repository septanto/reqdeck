use super::*;

fn b64url(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        out.push(TABLE[b0 >> 2] as char);
        out.push(TABLE[((b0 & 0x03) << 4) | (b1 >> 4)] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((b1 & 0x0f) << 2) | (b2 >> 6)] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[b2 & 0x3f] as char);
        }
    }
    out
}

#[test]
fn card_auth_helper_adds_switches_schemes_and_sends_encoded_basic_from_env_local() {
    let server = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
    let dir = workspace(&[
        (
            ".env.local",
            "basicUser=alice\nbasicPassword=super-secret\n",
        ),
        (
            "api.http",
            &format!(
                "### Profile\nGET {}/me\nAccept: application/json\n",
                server.url
            ),
        ),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");

    // 1. Click `+ Auth` -> adds `Authorization: Bearer {{accessToken}}`
    click(&mut h, "+ Auth");
    let text = h.state().workspace.buffer().unwrap().text().to_owned();
    assert!(
        text.contains("Authorization: Bearer {{accessToken}}\n"),
        "expected Bearer header, got:\n{text}"
    );

    // 2. Switch to Basic -> writes VS Code / IntelliJ convention `Basic {{basicUser}} {{basicPassword}}`
    click(&mut h, "Basic");
    let text = h.state().workspace.buffer().unwrap().text().to_owned();
    assert!(
        text.contains("Authorization: Basic {{basicUser}} {{basicPassword}}\n"),
        "expected Basic header, got:\n{text}"
    );

    // 3. Send and verify wire header is Base64(`alice:super-secret`) = `YWxpY2U6c3VwZXItc2VjcmV0`
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(2);
    wait_for_response(&mut h);
    let received = server.received();
    assert_eq!(
        received.header("authorization"),
        Some("Basic YWxpY2U6c3VwZXItc2VjcmV0")
    );
    // `.http` file keeps variable placeholders unencoded
    assert!(
        h.state()
            .workspace
            .buffer()
            .unwrap()
            .text()
            .contains("Authorization: Basic {{basicUser}} {{basicPassword}}")
    );

    // 4. Switch to API Key (Header -> Query) and then remove auth cleanly
    click(&mut h, "API Key");
    let text = h.state().workspace.buffer().unwrap().text().to_owned();
    assert!(!text.contains("Authorization:"), "got:\n{text}");
    assert!(text.contains("X-API-Key: {{apiKey}}\n"), "got:\n{text}");

    click(&mut h, "Query");
    let text = h.state().workspace.buffer().unwrap().text().to_owned();
    assert!(!text.contains("X-API-Key:"), "got:\n{text}");
    assert!(text.contains("?api_key={{apiKey}}\n"), "got:\n{text}");

    click(&mut h, "Remove auth");
    let text = h.state().workspace.buffer().unwrap().text().to_owned();
    assert!(!text.contains("api_key="), "got:\n{text}");
    assert!(h.query_by_label("+ Auth").is_some());
}

#[test]
fn hardcoded_secret_guard_moves_credential_to_env_local_and_updates_http() {
    let dir = workspace(&[
        (".gitignore", ".env.local\n"),
        (
            "api.http",
            "### Secret call\nGET https://api.test/me\nAuthorization: Bearer sk_live_literal_999\n",
        ),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");

    assert!(
        h.query_by_label(
            "Hardcoded secret detected in .http — Move to .env.local to keep credentials out of Git"
        )
        .is_some()
    );

    click(&mut h, "Move to .env.local…");
    let modal = h
        .state()
        .auth_secret_modal()
        .expect("secret modal should open");
    assert_eq!(modal.var_name, "accessToken");
    assert_eq!(modal.secret_value, "sk_live_literal_999");

    click(&mut h, "Save to .env.local");
    assert!(h.state().auth_secret_modal().is_none());

    let env_local = fs::read_to_string(dir.path().join(".env.local")).unwrap();
    assert_eq!(env_local, "accessToken=sk_live_literal_999\n");

    let http_text = h.state().workspace.buffer().unwrap().text().to_owned();
    assert!(
        http_text.contains("Authorization: Bearer {{accessToken}}\n"),
        "got:\n{http_text}"
    );
    assert!(!http_text.contains("sk_live_literal_999"));
    assert!(h.query_by_label("Move to .env.local…").is_none());
}

#[test]
fn bearer_jwt_in_env_local_shows_expiry_badge_and_inspect_popover_without_leaking_token() {
    let future_exp = posterman_core::auth::current_epoch_secs() + 3600;
    let header_b64 = b64url(br#"{"alg":"RS256","typ":"JWT"}"#);
    let payload_json =
        format!(r#"{{"sub":"usr_777","iss":"https://auth.example.test","exp":{future_exp}}}"#);
    let payload_b64 = b64url(payload_json.as_bytes());
    let jwt = format!("{header_b64}.{payload_b64}.signature_part");

    let dir = workspace(&[
        (".env.local", &format!("accessToken={jwt}\n")),
        (
            "api.http",
            "### Me\nGET https://api.test/me\nAuthorization: Bearer {{accessToken}}\n",
        ),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "api.http");

    assert!(h.query_by_label("Inspect JWT").is_some());
    click(&mut h, "Inspect JWT");

    assert!(h.query_by_label("JWT Preview").is_some());
    assert!(h.query_by_label("usr_777").is_some());
    assert!(h.query_by_label("https://auth.example.test").is_some());
    assert!(h.query_by_label("Source: .env.local").is_some());
    // Raw JWT secret from .env.local must never be rendered in the card preview
    assert!(h.query_by_label(&jwt).is_none());
}

#[test]
fn oauth2_token_response_shows_token_tab_claims_and_saves_to_env_local() {
    let future_exp = posterman_core::auth::current_epoch_secs() + 1800;
    let header_b64 = b64url(br#"{"alg":"RS256","typ":"JWT","kid":"key-1"}"#);
    let payload_json = format!(
        r#"{{"sub":"usr_849","iss":"https://auth.example.test","scope":"read:users write:quotes","exp":{future_exp}}}"#
    );
    let payload_b64 = b64url(payload_json.as_bytes());
    let jwt = format!("{header_b64}.{payload_b64}.sig_value");
    let body = format!(
        r#"{{"access_token":"{jwt}","token_type":"Bearer","expires_in":1800,"refresh_token":"rt_hidden_secret"}}"#
    );

    let server = TestServer::start(200, "application/json", body).unwrap();
    let dir = workspace(&[
        (".gitignore", ".env.local\n"),
        (
            "auth/login.http",
            &format!(
                "### Login\n# @name login\nPOST {}/oauth/token\nContent-Type: application/json\n\n{{}}\n",
                server.url
            ),
        ),
    ]);
    let mut h = harness(dir.path());
    click(&mut h, "login.http");
    click(&mut h, "Send");
    wait_for_response(&mut h);
    let _ = server.received();

    // Token tab appears automatically when response contains `access_token`.
    assert!(h.query_by_label("Token").is_some());
    click(&mut h, "Token");

    assert!(h.query_by_label("DECODED JWT CLAIMS").is_some());
    assert!(h.query_by_label("usr_849").is_some());
    assert!(h.query_by_label("read:users").is_some());
    assert!(h.query_by_label("write:quotes").is_some());
    assert!(h.query_by_label("Unverified locally · RS256").is_some());
    // Raw token stays masked by default
    assert!(h.query_by_label(&jwt).is_none());
    assert!(h.query_by_label("rt_hidden_secret").is_none());

    // Copy # @name ref copies cross-file reference
    click(&mut h, "Copy # @name ref");
    assert!(
        h.state()
            .status
            .contains("{{auth/login.http#login.response.body.access_token}}"),
        "status={}",
        h.state().status
    );

    // Save to .env.local… stores the access_token without touching .http
    click(&mut h, "Save to .env.local…");
    assert!(h.state().auth_secret_modal().is_some());
    click(&mut h, "Save to .env.local");
    assert!(h.state().auth_secret_modal().is_none());

    let saved = fs::read_to_string(dir.path().join(".env.local")).unwrap();
    assert_eq!(saved, format!("accessToken={jwt}\n"));
}
