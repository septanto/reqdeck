//! QuickJS host API, JSON-only boundary, secret-masked logging, and hook pipeline.

mod bindings;
mod host;
mod worker;

pub(crate) use worker::spawn_scripted;

#[cfg(test)]
mod tests {
    use super::worker::{
        DetachedWorkerTracker, MAX_DETACHED_CANCELLED_WORKERS, decode_script_body,
    };
    use crate::{
        script::{
            MAX_LOG_ENTRIES, MAX_SCRIPT_BODY_BYTES, OverlayOp, ScriptErrorKind, ScriptOutcome,
            ScriptVars,
        },
        test_support::TestServer,
        workspace::{PreparedRequest, Workspace},
    };
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::{Duration, Instant},
    };

    fn run_outcome(prepared: PreparedRequest, cancel: Arc<AtomicBool>) -> ScriptOutcome {
        crate::script::spawn(prepared, cancel, || {})
            .expect("spawn script worker")
            .recv_timeout(Duration::from_secs(10))
            .expect("receive outcome")
    }

    #[test]
    fn before_mutations_helpers_query_and_set_json_reach_server() {
        let server = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("users.http"),
            format!(
                "### Create\n# @name create\nGET {}/items?drop=1&keep=yes\nX-Old: bye\n",
                server.url
            ),
        )
        .unwrap();
        fs::write(
            dir.path().join("users.http.js"),
            r#"
posterman.script({
  before(req, ctx) {
    req.setHeader("X-File-Hook", "1");
    ctx.run.started = true;
  },
  requests: {
    create: {
      before(req, ctx) {
        expect(ctx.run.started).toBe(true);
        expect(req.query("keep")).toBe("yes");
        req.method = "POST";
        req.setQuery("tag", "a b");
        req.removeQuery("drop");
        req.removeHeader("X-Old");
        req.addHeader("X-Multi", "first");
        req.addHeader("X-Multi", "second");
        expect(req.allHeaders("x-multi")).toEqual(["first", "second"]);
        // Frozen headers reject direct assignment in strict mode.
        let threwHeaders = false;
        try { req.headers["x-hack"] = "nope"; } catch (_) { threwHeaders = true; }
        expect(threwHeaders).toBe(true);
        // Sealed req rejects unknown properties.
        let threwUnknown = false;
        try { req.unknownProp = 123; } catch (_) { threwUnknown = true; }
        expect(threwUnknown).toBe(true);

        const hash = crypto.sha256("hello");
        const mac = crypto.hmacSha256("k", "hello");
        const uid = crypto.uuid();
        const b64 = base64.encode("hi!");
        expect(base64.decode(b64)).toBe("hi!");
        expect(url.decode(url.encode("a b/c?d=1"))).toBe("a b/c?d=1");
        expect(now()).toBeGreaterThan(1_000_000_000_000);
        req.setHeader("X-Hash", hash);
        req.setHeader("X-Mac", mac);
        req.setHeader("X-Uid", uid);
        req.setJson({ literal: "{{not_expanded}}", name: "Ada" });
        expect(req.header("Content-Type")).toBe("application/json");
      },
      after(req, res, ctx) {
        expect(res.status).toBe(200);
        expect(res.json()).toEqual({ ok: true });
        expect(res.truncated).toBe(false);
        expect(ctx.error).toBe(null);
      },
    },
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("users.http")).unwrap();
        let prepared = ws.prepare_request().unwrap();
        let outcome = run_outcome(prepared, Arc::new(AtomicBool::new(false)));

        let response = outcome.response.expect("http response");
        assert_eq!(response.status, 200);
        assert_eq!(outcome.effective_method, "POST");
        assert!(outcome.effective_url.contains("keep=yes"));
        assert!(
            outcome.effective_url.contains("tag=a+b")
                || outcome.effective_url.contains("tag=a%20b")
        );
        assert!(!outcome.effective_url.contains("drop="));

        let report = outcome.report.expect("hook report");
        assert!(!report.has_failures(), "report={report:?}");
        assert_eq!(report.hooks.len(), 4); // load, file before, request before, request after

        let received = server.received();
        assert_eq!(received.method, "POST");
        assert_eq!(received.header("x-file-hook"), Some("1"));
        assert_eq!(received.header("x-old"), None);
        assert_eq!(received.header("content-type"), Some("application/json"));
        assert_eq!(
            received.header("x-hash"),
            Some("2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824")
        );
        assert_eq!(
            received.header("x-mac"),
            Some("406e4b43f87095aa86ca6299d25e875921fefa180f02043bb29bec5681c0c2d0")
        );
        let multi: Vec<&str> = received
            .headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("x-multi"))
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(multi, ["first", "second"]);
        assert_eq!(
            received.body,
            r#"{"literal":"{{not_expanded}}","name":"Ada"}"#
        );
    }

    #[test]
    fn req_abort_produces_no_network_call() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();

        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("abort.http"),
            format!("GET http://{addr}/never\n"),
        )
        .unwrap();
        fs::write(
            dir.path().join("abort.http.js"),
            r#"
posterman.script({
  before(req) {
    log("about to abort");
    req.abort("missing precondition");
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("abort.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );

        assert!(outcome.response.is_err());
        let report = outcome.report.unwrap();
        assert_eq!(report.aborted.as_deref(), Some("missing precondition"));
        assert_eq!(report.logs.len(), 1);
        assert_eq!(report.logs[0].message, "about to abort");
        assert_eq!(report.first_error().unwrap().kind, ScriptErrorKind::Aborted);
        // No connection was attempted.
        assert!(matches!(
            listener.accept(),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock
        ));
    }

    #[test]
    fn module_scope_vars_set_is_committed_and_visible_to_hooks() {
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("module.http"),
            format!("GET {}/module\n", server.url),
        )
        .unwrap();
        fs::write(
            dir.path().join("module.http.js"),
            r#"
vars.set("module_scope", "kept");
posterman.script({
  before(req) {
    expect(vars.get("module_scope")).toBe("kept");
    vars.set("from_hook", "hook-value");
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        let root = ws.root().unwrap().to_path_buf();
        ws.select(Path::new("module.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );

        assert!(outcome.response.is_ok());
        assert!(
            outcome.overlay.contains(&OverlayOp::Set {
                name: "module_scope".into(),
                value: "kept".into(),
            }),
            "overlay={:?}",
            outcome.overlay
        );
        assert!(outcome.overlay.contains(&OverlayOp::Set {
            name: "from_hook".into(),
            value: "hook-value".into(),
        }));
        let report = outcome.report.unwrap();
        assert!(!report.has_failures(), "report={report:?}");

        ws.apply_script_overlay(&root, None, &outcome.overlay)
            .unwrap();
        assert_eq!(ws.script_vars().get("module_scope"), Some("kept"));
        assert_eq!(ws.script_vars().get("from_hook"), Some("hook-value"));
    }

    #[test]
    fn vars_get_expands_file_and_env_values_against_live_overlay() {
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "envBase=env-{{token}}\n").unwrap();
        fs::write(
            dir.path().join("flow.http"),
            format!("@base = pre-{{{{token}}}}\nGET {}/flow\n", server.url),
        )
        .unwrap();
        fs::write(
            dir.path().join("flow.http.js"),
            r#"
posterman.script({
  before() {
    expect(vars.get("token")).toBe("old");
    vars.set("token", "new");
    expect(vars.get("token")).toBe("new");
    // Nested references in file @var and environment values must use the live overlay,
    // not the overlay snapshot captured when the send started.
    expect(vars.get("base")).toBe("pre-new");
    expect(vars.get("envBase")).toBe("env-new");
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        let root = ws.root().unwrap().to_path_buf();
        ws.apply_script_overlay(
            &root,
            Some(Path::new("env/dev.env")),
            &[OverlayOp::Set {
                name: "token".into(),
                value: "old".into(),
            }],
        )
        .unwrap();
        ws.select(Path::new("flow.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );

        assert!(outcome.response.is_ok());
        let report = outcome.report.unwrap();
        assert!(!report.has_failures(), "report={report:?}");
    }

    #[test]
    fn test_blocks_continue_after_failure_and_after_error_preserves_response() {
        let server = TestServer::start(
            201,
            "application/json",
            r#"{"id":"u1","items":[1,2,3],"tag":"beta"}"#,
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("checks.http"),
            format!("### Check\n# @name check\nGET {}/check\n", server.url),
        )
        .unwrap();
        fs::write(
            dir.path().join("checks.http.js"),
            r#"
posterman.script({
  requests: {
    check: {
      after(req, res) {
        const body = res.json();
        test("passes rich matchers", () => {
          expect(res.status).toBeOneOf([200, 201]);
          expect(res.status).not.toBe(404);
          expect(body).toHaveKey("id");
          expect(body.items).toHaveLength(3);
          expect(body.items).toContain(2);
          expect(body.tag).toMatch(/^be/);
          expect(res.elapsedMs).toBeLessThan(10_000);
          expect(body.items).toBeType("array");
          expect(body.id).toBeTruthy();
        });
        test("fails cleanly", () => {
          expect(res.status).toBe(500);
        });
        test("still runs after previous failure", () => {
          expect(body.id).toBe("u1");
        });
        // Bare expect fails fast at the end without hiding the response.
        expect(body.tag).toBe("prod");
      },
    },
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("checks.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );

        let response = outcome
            .response
            .expect("response must stay visible on after error");
        assert_eq!(response.status, 201);
        let report = outcome.report.unwrap();
        assert_eq!(report.tests.len(), 3);
        assert!(report.tests[0].passed);
        assert!(!report.tests[1].passed);
        assert_eq!(
            report.tests[1].location.as_ref().map(|l| l.file.as_str()),
            Some("checks.http.js")
        );
        assert!(report.tests[2].passed);
        let err = report.first_error().expect("bare expect failure recorded");
        assert_eq!(err.kind, ScriptErrorKind::Assertion);
        assert_eq!(
            err.location.as_ref().map(|l| l.file.as_str()),
            Some("checks.http.js")
        );
    }

    #[test]
    fn network_error_reaches_after_hooks_with_null_res_and_ctx_error() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener); // Closed port -> immediate connection refused.

        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("net.http"),
            format!("GET http://{addr}/down\n"),
        )
        .unwrap();
        fs::write(
            dir.path().join("net.http.js"),
            r#"
posterman.script({
  after(req, res, ctx) {
    expect(res).toBe(null);
    expect(ctx.error).toBeType("string");
    log("saw error: " + ctx.error);
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("net.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );

        assert!(outcome.response.is_err());
        let report = outcome.report.unwrap();
        assert!(!report.has_failures(), "report={report:?}");
        assert_eq!(report.logs.len(), 1);
        assert!(report.logs[0].message.starts_with("saw error: "));
    }

    #[test]
    fn transactional_vars_staging_response_ref_expansion_and_diagnostics() {
        let server = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("flow.http"),
            format!(
                "@shadowed = from-file\n@cachedTok = {{{{login.response.body.access_token}}}}\n\n### Login\n# @name login\nGET {}/login\n\n### Run\n# @name run\nGET {}/run\n",
                server.url, server.url
            ),
        )
        .unwrap();
        fs::write(
            dir.path().join("flow.http.js"),
            r#"
posterman.script({
  before() {
    // Reads @cachedTok expanded via ResponseCache snapshot.
    expect(vars.require("cachedTok")).toBe("jwt-from-cache");
    vars.set("staged_ok", "committed");
    expect(vars.get("staged_ok")).toBe("committed");
    vars.set("shadowed", "from-script");
  },
  requests: {
    run: {
      after() {
        // Throws after writing -> staged write must roll back!
        vars.set("rolled_back", "should-not-commit");
        expect(vars.get("rolled_back")).toBe("should-not-commit");
        throw new Error("boom in after");
      },
    },
    typo_name: {
      before() {},
    },
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        let root = ws.root().unwrap().to_path_buf();
        ws.record_named_response(
            &root,
            None,
            PathBuf::from("flow.http"),
            "login".into(),
            &crate::http::HttpResponse {
                status: 200,
                reason: "OK".into(),
                url: format!("{}/login", server.url),
                elapsed: Duration::ZERO,
                headers: vec![],
                body: br#"{"access_token":"jwt-from-cache"}"#.to_vec(),
                pretty_json: None,
                json_tree: None,
                format: crate::response_format::ResponseFormat::Plain,
                prepared: None,
            },
        );
        ws.select(Path::new("flow.http")).unwrap();
        let prepared = ws.prepare_request_by_index(1).unwrap();
        let outcome = run_outcome(prepared, Arc::new(AtomicBool::new(false)));

        assert!(outcome.response.is_ok());
        // `before` committed `staged_ok` and `shadowed`, while `after`'s `rolled_back` was discarded.
        assert!(outcome.overlay.contains(&OverlayOp::Set {
            name: "staged_ok".into(),
            value: "committed".into(),
        }));
        assert!(!outcome.overlay.iter().any(|op| matches!(
            op,
            OverlayOp::Set { name, .. } if name == "rolled_back"
        )));

        let report = outcome.report.unwrap();
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("unknown request '# @name typo_name'")),
            "warnings={:?}",
            report.warnings
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("shadowed by a file @shadowed")),
            "warnings={:?}",
            report.warnings
        );
    }

    #[test]
    fn rejects_async_hooks_duplicate_script_calls_and_warns_when_unregistered() {
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.http"), format!("GET {}/a\n", server.url)).unwrap();

        // 1. Async hook rejected.
        fs::write(
            dir.path().join("a.http.js"),
            "posterman.script({ async before() {} });\n",
        )
        .unwrap();
        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("a.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_err());
        assert!(
            outcome
                .report
                .unwrap()
                .first_error()
                .unwrap()
                .message
                .contains("Async")
        );

        // 2. Calling posterman.script twice rejected.
        fs::write(
            dir.path().join("a.http.js"),
            "posterman.script({});\nposterman.script({});\n",
        )
        .unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_err());
        assert!(
            outcome
                .report
                .unwrap()
                .first_error()
                .unwrap()
                .message
                .contains("only be called once")
        );

        // 3. Evaluating cleanly without calling posterman.script produces a warning and still sends.
        fs::write(dir.path().join("a.http.js"), "const x = 1 + 1;\n").unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_ok());
        assert!(
            outcome
                .report
                .unwrap()
                .warnings
                .iter()
                .any(|w| w.contains("without calling posterman.script"))
        );
    }

    #[test]
    fn secret_masking_and_log_and_overlay_caps_work() {
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(".env.local"),
            "local_api_secret=my-super-local-secret\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("mask.http"),
            format!("GET {}/mask\n", server.url),
        )
        .unwrap();
        fs::write(
            dir.path().join("mask.http.js"),
            r#"
posterman.script({
  before() {
    const localVal = vars.require("local_api_secret");
    vars.set("session_token", "script-bearer-xyz");
    vars.set("plain_note", "hello-world");
    log("local=" + localVal + " tok=" + vars.get("session_token") + " note=" + vars.get("plain_note"));
    for (let i = 0; i < 300; i += 1) {
      log("line " + i);
    }
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("mask.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_ok());
        let report = outcome.report.unwrap();
        assert_eq!(report.logs.len(), MAX_LOG_ENTRIES);
        assert!(report.logs_truncated);
        assert_eq!(report.logs[0].message, "local=*** tok=*** note=hello-world");
        assert!(!report.logs[0].message.contains("my-super-local-secret"));
        assert!(!report.logs[0].message.contains("script-bearer-xyz"));

        // ScriptVars cap enforcement (64 entries).
        let mut vars = ScriptVars::default();
        for i in 0..super::super::MAX_SCRIPT_VARS_ENTRIES {
            vars.set(format!("v{i}"), "ok".into()).unwrap();
        }
        assert!(vars.set("overflow".into(), "no".into()).is_err());
    }

    #[test]
    fn cancel_interrupts_host_callback_loop_and_skips_after_hooks() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("loop.http"),
            "GET http://127.0.0.1:1/never\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("loop.http.js"),
            r#"
// @timeout 80
posterman.script({
  before() {
    while (true) {
      crypto.sha256("payload");
    }
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("loop.http")).unwrap();
        let started = Instant::now();
        let outcome = run_outcome(
            ws.prepare_request().unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_err());
        assert_eq!(
            outcome.report.unwrap().first_error().unwrap().kind,
            ScriptErrorKind::Timeout
        );
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "host callback loop should stop promptly, took {:?}",
            started.elapsed()
        );

        // Also verify cancelling before/during HTTP skips `after` hooks.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        let server = std::thread::spawn(move || {
            use std::io::{BufRead, BufReader, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            cancel_bg.store(true, Ordering::Relaxed);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        });
        fs::write(
            dir.path().join("skip.http"),
            format!("GET http://{addr}/skip\n"),
        )
        .unwrap();
        fs::write(
            dir.path().join("skip.http.js"),
            r#"
posterman.script({
  after() {
    log("after-should-not-run");
  },
});
"#,
        )
        .unwrap();
        ws.select(Path::new("skip.http")).unwrap();
        let outcome = run_outcome(ws.prepare_request().unwrap(), cancel);
        server.join().unwrap();
        let report = outcome.report.unwrap();
        assert!(
            report.logs.is_empty(),
            "after hook should have been skipped: {report:?}"
        );
    }

    #[test]
    fn target_example_login_then_create_user_end_to_end() {
        let login_server =
            TestServer::start(200, "application/json", r#"{"access_token":"tok-abc-123"}"#)
                .unwrap();
        let create_server =
            TestServer::start(201, "application/json", r#"{"id":"usr_42","name":"Ada"}"#).unwrap();

        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("users.http"),
            format!(
                "### Login\n# @name login\nPOST {}/login\n\n### Create user\n# @name create_user\nPOST {}/users\n",
                login_server.url, create_server.url
            ),
        )
        .unwrap();
        fs::write(
            dir.path().join("users.http.js"),
            r#"
// @timeout 1500
posterman.script({
  before(req) {
    req.setHeader("Accept", "application/json");
  },
  after(req, res, ctx) {
    log(`${req.method} ${req.url} -> ${res ? res.status : ctx.error}`);
  },
  requests: {
    login: {
      after(req, res) {
        test("returns access token", () => {
          expect(res.status).toBe(200);
          expect(res.json().access_token).toBeType("string");
        });
        vars.set("token", res.json().access_token);
      },
    },
    create_user: {
      before(req) {
        req.setHeader("Authorization", `Bearer ${vars.require("token")}`);
        req.setJson({ name: "Ada", role: "admin" });
      },
      after(req, res) {
        test("returns created user", () => {
          expect(res.status).toBeOneOf([200, 201]);
          expect(res.json().id).toBeTruthy();
        });
        vars.set("last_user_id", res.json().id);
      },
    },
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("users.http")).unwrap();
        let root = ws.root().unwrap().to_path_buf();

        // 1. Run login
        let login_outcome = run_outcome(
            ws.prepare_request_by_index(0).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(login_outcome.response.unwrap().status, 200);
        let login_report = login_outcome.report.unwrap();
        assert_eq!(login_report.passed_count(), 1);
        assert_eq!(login_report.failed_test_count(), 0);
        ws.apply_script_overlay(&root, None, &login_outcome.overlay)
            .unwrap();
        assert_eq!(ws.script_vars().get("token"), Some("tok-abc-123"));

        // 2. Run create_user using token set by login
        let create_outcome = run_outcome(
            ws.prepare_request_by_index(1).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(create_outcome.response.unwrap().status, 201);
        let create_report = create_outcome.report.unwrap();
        assert_eq!(create_report.passed_count(), 1);
        assert_eq!(create_report.failed_test_count(), 0);
        ws.apply_script_overlay(&root, None, &create_outcome.overlay)
            .unwrap();
        assert_eq!(ws.script_vars().get("last_user_id"), Some("usr_42"));

        let received = create_server.received();
        assert_eq!(received.header("accept"), Some("application/json"));
        assert_eq!(received.header("authorization"), Some("Bearer tok-abc-123"));
        assert_eq!(received.header("content-type"), Some("application/json"));
        assert_eq!(received.body, r#"{"name":"Ada","role":"admin"}"#);
    }

    #[test]
    fn detached_worker_cap_refuses_excess_cancelled_script_workers() {
        let tracker = DetachedWorkerTracker::new(MAX_DETACHED_CANCELLED_WORKERS);
        let mut live_tokens = Vec::new();
        let mut retained_flags = Vec::new();
        for _ in 0..MAX_DETACHED_CANCELLED_WORKERS {
            let flag = Arc::new(AtomicBool::new(false));
            let token = tracker.register(&flag).expect("slot available");
            // Simulate cancelling the worker while it is still stuck terminating.
            flag.store(true, Ordering::Relaxed);
            live_tokens.push(token);
            retained_flags.push(flag);
        }
        let next = Arc::new(AtomicBool::new(false));
        let err = tracker.register(&next).unwrap_err();
        assert!(
            format!("{err:#}").contains("Too many cancelled scripts"),
            "err={err:#}"
        );
        // Once one cancelled worker finishes (drops its liveness token), registration succeeds
        // even though the caller still retains its cancelled `flag`.
        live_tokens.pop();
        assert!(tracker.register(&next).is_ok());
        drop(retained_flags);
    }

    #[test]
    fn response_body_truncation_avoids_splitting_utf8_chars() {
        // Multi-byte char 'é' (0xC3 0xA9) placed right across the 8 MiB boundary.
        let mut bytes = vec![b'a'; MAX_SCRIPT_BODY_BYTES - 1];
        bytes.extend_from_slice("étail".as_bytes());
        let decoded = decode_script_body(&bytes);
        assert_eq!(decoded.len(), MAX_SCRIPT_BODY_BYTES - 1);
        assert!(!decoded.contains('\u{FFFD}'));
    }

    #[test]
    fn slow_http_exceeding_script_timeout_does_not_timeout_set_response_or_after() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                // Exceed the 50 ms script hook timeout during HTTP I/O.
                std::thread::sleep(Duration::from_millis(120));
                let mut resp =
                    String::from("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n");
                for i in 0..40 {
                    resp.push_str(&format!("X-H-{i}: value-{i}\r\n"));
                }
                let body = r#"{"ok":true}"#;
                resp.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("slow.http"),
            format!("### Slow\n# @name slow\nGET http://{addr}/slow\n"),
        )
        .unwrap();
        fs::write(
            dir.path().join("slow.http.js"),
            r#"// @timeout 50
posterman.script({
  before(req) {
    // Burn some JS jumps right before HTTP so the interrupt counter is near a check.
    let n = 0;
    for (let i = 0; i < 9500; i++) n += i;
    req.setHeader("X-N", String(n));
  },
  after(req, res) {
    test("ran after slow http", () => {
      expect(res.status).toBe(200);
      expect(res.json().ok).toBe(true);
    });
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("slow.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_by_index(0).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        server.join().unwrap();

        assert_eq!(outcome.response.unwrap().status, 200);
        let report = outcome.report.unwrap();
        assert!(!report.has_hook_error(), "hooks: {:?}", report.hooks);
        assert_eq!(report.passed_count(), 1);
    }

    #[test]
    fn secret_masking_covers_test_names_hook_errors_aborts_and_pre_send_errors() {
        let server = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(".env.local"),
            "api_secret=top-secret-9999\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("mask.http"),
            format!(
                "### Abort\n# @name abort_req\nGET {}/a\n\n### AfterErr\n# @name after_err\nGET {}/b\n",
                server.url, server.url
            ),
        )
        .unwrap();
        fs::write(
            dir.path().join("mask.http.js"),
            r#"
posterman.script({
  requests: {
    abort_req: {
      before(req) {
        vars.set("staged_token", "staged-secret-7777");
        req.abort("leak " + vars.require("api_secret") + " and " + vars.require("staged_token"));
      },
    },
    after_err: {
      after(req, res) {
        const s = vars.require("api_secret");
        test("check " + s, () => {
          expect(s).toBe("other");
        });
        expect(s).toBe("nope");
      },
    },
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("mask.http")).unwrap();

        // 1. Aborted before-hook masks both .env.local and staged secret in abort, hook error, and outcome err.
        let abort_outcome = run_outcome(
            ws.prepare_request_by_index(0).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        let err_text = format!("{:#}", abort_outcome.response.unwrap_err());
        assert!(!err_text.contains("top-secret-9999"), "{err_text}");
        assert!(!err_text.contains("staged-secret-7777"), "{err_text}");
        let abort_report = abort_outcome.report.unwrap();
        let aborted = abort_report.aborted.as_deref().unwrap_or("");
        assert!(!aborted.contains("top-secret-9999"), "{aborted}");
        assert!(!aborted.contains("staged-secret-7777"), "{aborted}");
        let formatted_abort = abort_report.format_text();
        assert!(
            !formatted_abort.contains("top-secret-9999"),
            "{formatted_abort}"
        );
        assert!(
            !formatted_abort.contains("staged-secret-7777"),
            "{formatted_abort}"
        );

        // 2. Test name, test error, and bare expect hook error all mask secrets.
        let after_outcome = run_outcome(
            ws.prepare_request_by_index(1).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(after_outcome.response.unwrap().status, 200);
        let after_report = after_outcome.report.unwrap();
        assert_eq!(after_report.tests.len(), 1);
        assert!(
            !after_report.tests[0].name.contains("top-secret-9999"),
            "{}",
            after_report.tests[0].name
        );
        let formatted_after = after_report.format_text();
        assert!(
            !formatted_after.contains("top-secret-9999"),
            "{formatted_after}"
        );
        assert!(formatted_after.contains("***"), "{formatted_after}");
    }

    #[test]
    fn script_vars_unset_falls_back_to_env_value_within_same_send() {
        let server = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "token=from-env\n").unwrap();
        fs::write(
            dir.path().join("unset.http"),
            format!(
                "@wrapped = W:{{{{token}}}}\n### Run\n# @name run\nGET {}/u\n",
                server.url
            ),
        )
        .unwrap();
        fs::write(
            dir.path().join("unset.http.js"),
            r#"
posterman.script({
  before(req) {
    const beforeUnset = vars.get("token");
    vars.unset("token");
    const afterUnset = vars.get("token");
    const wrapped = vars.get("wrapped");
    req.setHeader("X-Before", String(beforeUnset));
    req.setHeader("X-After", String(afterUnset));
    req.setHeader("X-Wrapped", String(wrapped));
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        let root = ws.root().unwrap().to_path_buf();
        ws.apply_script_overlay(
            &root,
            Some(Path::new("env/dev.env")),
            &[OverlayOp::Set {
                name: "token".into(),
                value: "from-script".into(),
            }],
        )
        .unwrap();
        ws.select(Path::new("unset.http")).unwrap();

        let outcome = run_outcome(
            ws.prepare_request_by_index(0).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(outcome.response.unwrap().status, 200);
        let received = server.received();
        assert_eq!(received.header("x-before"), Some("from-script"));
        assert_eq!(received.header("x-after"), Some("from-env"));
        assert_eq!(received.header("x-wrapped"), Some("W:from-env"));
    }
}
