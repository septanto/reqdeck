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
            HookPhase, HookReport, MAX_LOG_ENTRIES, MAX_SCRIPT_BODY_BYTES, OverlayOp, ScriptError,
            ScriptErrorKind, ScriptOutcome, ScriptVars,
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

    fn first_error(report: &HookReport) -> Option<&ScriptError> {
        report.hooks.iter().find_map(|hook| hook.error.as_ref())
    }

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
beforeEach((req, ctx) => {
  req.setHeader("X-File-Hook", "1");
  ctx.run.order = ["beforeEach"];
  expect(reqdeck.version).toBeType("string");
  expect(reqdeck.script).toBe(undefined);
});

afterEach((res, req, ctx) => {
  ctx.run.order.push("afterEach");
  expect(res.status).toBe(200);
  expect(req.method).toBe("POST");
  expect(ctx.run.order).toEqual([
    "beforeEach",
    "request.before",
    "request.after",
    "afterEach",
  ]);
  expect(ctx).not.toHaveKey("error");
  // Post-send req mutation throws the updated error message.
  let errMsg = "";
  try { req.setHeader("X-Late", "1"); } catch (e) { errMsg = e.message; }
  expect(errMsg).toBe("Cannot call req.setHeader() after the request has been sent");
});

request("create", {
  before(req, ctx) {
    ctx.run.order.push("request.before");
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
  after(res, req, ctx) {
    ctx.run.order.push("request.after");
    expect(res.status).toBe(200);
    expect(res.json()).toEqual({ ok: true });
    expect(res.truncated).toBe(false);
    expect(req.method).toBe("POST");
    expect(ctx).not.toHaveKey("error");
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("users.http")).unwrap();
        let prepared = ws.prepare_request_with_scripts(true).unwrap();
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
        let phases: Vec<HookPhase> = report.hooks.iter().map(|h| h.phase).collect();
        assert_eq!(
            phases,
            vec![
                HookPhase::Load,
                HookPhase::BeforeEach,
                HookPhase::RequestBefore,
                HookPhase::RequestAfter,
                HookPhase::AfterEach,
            ]
        );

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
beforeEach((req) => {
  log("about to abort");
  req.abort("missing precondition");
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("abort.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_with_scripts(true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );

        assert!(outcome.response.is_err());
        let report = outcome.report.unwrap();
        assert_eq!(report.aborted.as_deref(), Some("missing precondition"));
        assert_eq!(report.logs.len(), 1);
        assert_eq!(report.logs[0].message, "about to abort");
        assert_eq!(first_error(&report).unwrap().kind, ScriptErrorKind::Aborted);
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
beforeEach((req) => {
  expect(vars.get("module_scope")).toBe("kept");
  vars.set("from_hook", "hook-value");
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        let root = ws.root().unwrap().to_path_buf();
        ws.select(Path::new("module.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_with_scripts(true).unwrap(),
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

        ws.apply_script_overlay_in_session(ws.session_generation(), &root, &outcome.overlay)
            .unwrap();
        assert_eq!(
            ws.script_vars()
                .as_values_ref()
                .get("module_scope")
                .map(String::as_str),
            Some("kept")
        );
        assert_eq!(
            ws.script_vars()
                .as_values_ref()
                .get("from_hook")
                .map(String::as_str),
            Some("hook-value")
        );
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
beforeEach(() => {
  expect(vars.get("token")).toBe("old");
  vars.set("token", "new");
  expect(vars.get("token")).toBe("new");
  // Nested references in file @var and environment values must use the live overlay,
  // not the overlay snapshot captured when the send started.
  expect(vars.get("base")).toBe("pre-new");
  expect(vars.get("envBase")).toBe("env-new");
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        let root = ws.root().unwrap().to_path_buf();
        ws.apply_script_overlay_in_session(
            ws.session_generation(),
            &root,
            &[OverlayOp::Set {
                name: "token".into(),
                value: "old".into(),
            }],
        )
        .unwrap();
        ws.select(Path::new("flow.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_with_scripts(true).unwrap(),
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
request("check", {
  after(res) {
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
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("checks.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_with_scripts(true).unwrap(),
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
        assert!(
            report
                .tests
                .iter()
                .all(|test| test.phase == HookPhase::RequestAfter)
        );
        let Some(Ok(script)) = ws.paired_script() else {
            panic!("sidecar is open");
        };
        assert_eq!(report.source_fingerprint, Some(script.fingerprint()));
        let err = first_error(&report).expect("bare expect failure recorded");
        assert_eq!(err.kind, ScriptErrorKind::Assertion);
        assert_eq!(
            err.location.as_ref().map(|l| l.file.as_str()),
            Some("checks.http.js")
        );
    }

    #[test]
    fn transport_error_runs_on_error_hooks_and_skips_after_while_http_500_runs_after() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener); // Closed port -> immediate connection refused.

        let server_500 = TestServer::start(500, "text/plain", "server error").unwrap();

        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("net.http"),
            format!(
                "### Down\n# @name down\nGET http://{addr}/down\n\n### Boom\n# @name boom\nGET {}/boom\n",
                server_500.url
            ),
        )
        .unwrap();
        fs::write(
            dir.path().join("net.http.js"),
            r#"
afterEach((res, req, ctx) => {
  log("afterEach:" + res.status + ":" + req.method);
});

onError((err, req, ctx) => {
  expect(err).toBeType("string");
  expect(req.method).toBe("GET");
  expect(ctx).not.toHaveKey("error");
  let errMsg = "";
  try { req.abort("nope"); } catch (e) { errMsg = e.message; }
  expect(errMsg).toBe("Cannot call req.abort() after the request has been sent");
  log("file-onError:" + err);
  vars.set("from_on_error", "committed");
});

request("down", {
  after() {
    log("request-after-should-not-run");
  },
  onError(err, req, ctx) {
    expect(err).toBeType("string");
    log("request-onError:" + req.url);
    ctx.run.seenReqErr = true;
  },
});

request("boom", {
  after(res) {
    log("request-after:" + res.status);
  },
  onError() {
    log("request-onError-should-not-run");
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("net.http")).unwrap();

        // 1. Transport error routes to request.onError -> onError and skips after / afterEach.
        let down_outcome = run_outcome(
            ws.prepare_request_by_index_with_scripts(0, true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(down_outcome.response.is_err());
        let down_report = down_outcome.report.unwrap();
        assert!(!down_report.has_failures(), "report={down_report:?}");
        let down_phases: Vec<HookPhase> = down_report.hooks.iter().map(|h| h.phase).collect();
        assert_eq!(
            down_phases,
            vec![HookPhase::Load, HookPhase::RequestError, HookPhase::OnError]
        );
        assert_eq!(down_report.logs.len(), 2);
        assert!(down_report.logs[0].message.starts_with("request-onError:"));
        assert!(down_report.logs[1].message.starts_with("file-onError:"));
        assert!(down_outcome.overlay.contains(&OverlayOp::Set {
            name: "from_on_error".into(),
            value: "committed".into(),
        }));

        // 2. HTTP 500 is an HTTP response -> runs request.after -> afterEach, skips onError.
        let boom_outcome = run_outcome(
            ws.prepare_request_by_index_with_scripts(1, true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(boom_outcome.response.unwrap().status, 500);
        let boom_report = boom_outcome.report.unwrap();
        assert!(!boom_report.has_failures(), "report={boom_report:?}");
        let boom_phases: Vec<HookPhase> = boom_report.hooks.iter().map(|h| h.phase).collect();
        assert_eq!(
            boom_phases,
            vec![
                HookPhase::Load,
                HookPhase::RequestAfter,
                HookPhase::AfterEach
            ]
        );
        let boom_logs: Vec<&str> = boom_report
            .logs
            .iter()
            .map(|l| l.message.as_str())
            .collect();
        assert_eq!(boom_logs, vec!["request-after:500", "afterEach:500:GET"]);
    }

    #[test]
    fn on_error_hook_failure_rolls_back_vars_and_preserves_transport_error() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);

        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("err.http"),
            format!("GET http://{addr}/down\n"),
        )
        .unwrap();
        fs::write(
            dir.path().join("err.http.js"),
            r#"
onError(() => {
  vars.set("rolled_back_err", "nope");
  throw new Error("onError exploded");
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("err.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_with_scripts(true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_err());
        assert!(!outcome.overlay.iter().any(|op| matches!(
            op,
            OverlayOp::Set { name, .. } if name == "rolled_back_err"
        )));
        let report = outcome.report.unwrap();
        assert!(report.has_hook_error());
        assert_eq!(report.hooks.last().unwrap().phase, HookPhase::OnError);
        assert!(
            first_error(&report)
                .unwrap()
                .message
                .contains("onError exploded")
        );
    }

    #[test]
    fn transactional_vars_staging_response_ref_expansion_and_diagnostics() {
        let server = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("flow.http"),
            format!(
                "@overridden = from-file\n@cachedTok = {{{{login.response.body.access_token}}}}\n\n### Login\n# @name login\nGET {}/login\n\n### Run\n# @name run\nGET {}/run\n",
                server.url, server.url
            ),
        )
        .unwrap();
        fs::write(
            dir.path().join("flow.http.js"),
            r#"
beforeEach(() => {
  // Reads @cachedTok expanded via ResponseCache snapshot.
  expect(vars.require("cachedTok")).toBe("jwt-from-cache");
  vars.set("staged_ok", "committed");
  expect(vars.get("staged_ok")).toBe("committed");
  // Session vars override file @var immediately without shadowing warnings.
  expect(vars.get("overridden")).toBe("from-file");
  vars.set("overridden", "from-script");
  expect(vars.get("overridden")).toBe("from-script");
  // Plain vars.get does not read OS env; vars.env reads it explicitly.
  expect(vars.get("CARGO_PKG_NAME")).toBe(undefined);
  expect(vars.env("CARGO_PKG_NAME")).toBeType("string");
  expect(vars.env("REQDECK_TEST_UNSET_ENV_VAR_9F7A")).toBe(undefined);
  let badNameErr = false;
  try { vars.env("bad name"); } catch (e) { badNameErr = true; }
  expect(badNameErr).toBe(true);
  let nonStringErr = false;
  try { vars.env(123); } catch (e) { nonStringErr = true; }
  expect(nonStringErr).toBe(true);
});

request("run", {
  after() {
    // Throws after writing -> staged write must roll back!
    vars.set("rolled_back", "should-not-commit");
    expect(vars.get("rolled_back")).toBe("should-not-commit");
    throw new Error("boom in after");
  },
});

request("typo_name", {
  before() {},
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        let root = ws.root().unwrap().to_path_buf();
        ws.record_named_response_in_session(
            ws.session_generation(),
            &root,
            PathBuf::from("flow.http"),
            "login".into(),
            &crate::http::HttpResponse {
                status: 200,
                reason: "OK".into(),
                url: format!("{}/login", server.url),
                elapsed: Duration::ZERO,
                headers: vec![],
                body: br#"{"access_token":"jwt-from-cache"}"#.to_vec(),
                json_tree: None,
                format: crate::response_format::ResponseFormat::Plain,
                prepared: None,
            },
        );
        ws.select(Path::new("flow.http")).unwrap();
        let prepared = ws.prepare_request_by_index_with_scripts(1, true).unwrap();
        let outcome = run_outcome(prepared, Arc::new(AtomicBool::new(false)));

        assert!(outcome.response.is_ok());
        // `before` committed `staged_ok` and `overridden`, while `after`'s `rolled_back` was discarded.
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
            !report
                .warnings
                .iter()
                .any(|w| w.contains("shadowed by a file")),
            "warnings={:?}",
            report.warnings
        );
    }

    #[test]
    fn validates_dsl_registration_rules_and_warns_when_unregistered() {
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("a.http"),
            format!("### A\n# @name a\nGET {}/a\n", server.url),
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("a.http")).unwrap();

        let cases = [
            ("beforeEach(async () => {});\n", "Async"),
            ("afterEach(async () => {});\n", "Async"),
            ("onError(async () => {});\n", "Async"),
            ("request('a', { async onError() {} });\n", "Async"),
            (
                "beforeEach(() => {});\nbeforeEach(() => {});\n",
                "beforeEach() may only be called once per file",
            ),
            (
                "afterEach(() => {});\nafterEach(() => {});\n",
                "afterEach() may only be called once per file",
            ),
            (
                "onError(() => {});\nonError(() => {});\n",
                "onError() may only be called once per file",
            ),
            (
                "request('a', {});\nrequest('a', {});\n",
                "Duplicate request(\"a\") registration",
            ),
            (
                "request('a', { bad() {} });\n",
                "Unknown hook \"bad\" in request(\"a\"); expected \"before\", \"after\", or \"onError\"",
            ),
            ("request('', {});\n", "non-empty string id"),
            ("request(123, {});\n", "non-empty string id"),
            ("request('a', null);\n", "expects a hooks object"),
            (
                "beforeEach(() => { afterEach(() => {}); });\n",
                "afterEach() must be called at top level",
            ),
            (
                "beforeEach(() => { request('a', {}); });\n",
                "request() must be called at top level",
            ),
        ];

        for (source, expected) in cases {
            fs::write(dir.path().join("a.http.js"), source).unwrap();
            let outcome = run_outcome(
                ws.prepare_request_with_scripts(true).unwrap(),
                Arc::new(AtomicBool::new(false)),
            );
            assert!(
                outcome.response.is_err(),
                "expected failure for source:\n{source}"
            );
            let msg = first_error(&outcome.report.unwrap())
                .expect("hook error")
                .message
                .clone();
            assert!(
                msg.contains(expected),
                "source={source:?}\nexpected={expected:?}\ngot={msg:?}"
            );
        }

        // Evaluating cleanly without calling any registration function produces a warning and still sends.
        fs::write(dir.path().join("a.http.js"), "const x = 1 + 1;\n").unwrap();
        let outcome = run_outcome(
            ws.prepare_request_with_scripts(true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_ok());
        assert!(
            outcome
                .report
                .unwrap()
                .warnings
                .iter()
                .any(|w| w.contains("without registering any hooks"))
        );
    }

    #[test]
    fn secret_masking_and_log_and_overlay_caps_work() {
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(
            dir.path().join("env/dev.env"),
            "env_api_secret=my-super-env-secret\n",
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
beforeEach(() => {
  const envVal = vars.require("env_api_secret");
  const procVal = vars.env("CARGO_PKG_NAME");
  vars.set("session_token", "script-bearer-xyz");
  vars.set("plain_note", "hello-world");
  log("env=" + envVal + " proc=" + procVal + " tok=" + vars.get("session_token") + " note=" + vars.get("plain_note"));
  for (let i = 0; i < 300; i += 1) {
    log("line " + i);
  }
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        ws.select(Path::new("mask.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_with_scripts(true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_ok());
        let report = outcome.report.unwrap();
        assert_eq!(report.logs.len(), MAX_LOG_ENTRIES);
        assert!(report.logs_truncated);
        assert_eq!(
            report.logs[0].message,
            "env=*** proc=*** tok=*** note=hello-world"
        );
        assert!(!report.logs[0].message.contains("my-super-env-secret"));
        assert!(!report.logs[0].message.contains("script-bearer-xyz"));

        // ScriptVars cap enforcement (64 entries).
        let mut vars = ScriptVars::default();
        for i in 0..super::super::MAX_SCRIPT_VARS_ENTRIES {
            vars.set(format!("v{i}"), "ok".into()).unwrap();
        }
        assert!(vars.set("overflow".into(), "no".into()).is_err());
    }

    #[test]
    fn swallowed_host_interrupt_still_times_out_and_discards_vars() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("swallow.http"),
            "GET http://127.0.0.1:1/never\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("swallow.http.js"),
            r#"
// @timeout 80
beforeEach(() => {
  vars.set("leaked", "committed");
  // Straight-line host work that outlasts the deadline without any loop back-edge, so only
  // the (catchable) host-callback check can observe the timeout.
  const big = "x".repeat(16 * 1024 * 1024);
  try { crypto.sha256(big); } catch (_e) {}
  try { crypto.sha256(big); } catch (_e) {}
  try { crypto.sha256(big); } catch (_e) {}
  try { crypto.sha256(big); } catch (_e) {}
  try { crypto.sha256(big); } catch (_e) {}
  try { crypto.sha256(big); } catch (_e) {}
});
"#,
        )
        .unwrap();
        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("swallow.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_with_scripts(true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_err());
        assert_eq!(
            first_error(&outcome.report.unwrap()).unwrap().kind,
            ScriptErrorKind::Timeout
        );
        assert!(outcome.overlay.is_empty());
    }

    #[test]
    fn warnings_mask_secrets_and_overwritten_secrets_stay_masked() {
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(
            dir.path().join("env/dev.env"),
            "env_api_secret=my-super-env-secret\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("warn.http"),
            format!("GET {}/warn\n", server.url),
        )
        .unwrap();
        fs::write(
            dir.path().join("warn.http.js"),
            r#"
request(vars.require("env_api_secret"), { before() {} });
beforeEach(() => {
  vars.set("session_token", "script-bearer-xyz");
  const held = vars.get("session_token");
  vars.set("session_token", "replaced");
  log("held=" + held);
  throw new Error("boom " + held);
});
"#,
        )
        .unwrap();
        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        ws.select(Path::new("warn.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_with_scripts(true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        let report = outcome.report.unwrap();
        let text = report.format_text();
        assert!(!text.contains("my-super-local-secret"), "{text}");
        assert!(!text.contains("script-bearer-xyz"), "{text}");
        assert!(!report.warnings.is_empty());
        assert_eq!(report.logs[0].message, "held=***");
    }

    #[test]
    fn test_results_and_warnings_are_capped() {
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("cap.http"),
            format!("GET {}/cap\n", server.url),
        )
        .unwrap();
        fs::write(
            dir.path().join("cap.http.js"),
            r#"
afterEach(() => {
  for (let i = 0; i < 2000; i += 1) {
    test("t" + i + "-" + "x".repeat(200), () => {});
  }
});
"#,
        )
        .unwrap();
        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("cap.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_with_scripts(true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        let report = outcome.report.unwrap();
        assert!(report.tests_truncated);
        assert_eq!(report.test_count(), 2000);
        assert_eq!(report.passed_count(), 2000);
        assert!(report.tests.len() <= super::super::MAX_TEST_ENTRIES);
        let bytes: usize = report.tests.iter().map(|t| t.name.len()).sum();
        assert!(bytes <= super::super::MAX_TEST_BYTES);
    }

    #[test]
    fn prelude_survives_hijacked_globals_cycles_and_null_prototype_values() {
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("prim.http"),
            format!("GET {}/prim\nX-A: 1\n", server.url),
        )
        .unwrap();
        fs::write(
            dir.path().join("prim.http.js"),
            r#"
const boom = () => { throw new Error("hijacked"); };
Array.isArray = boom;
JSON.stringify = boom;
Object.freeze = boom;
Object.defineProperty = boom;
Array.from = boom;
Array.prototype.map = boom;
Array.prototype.filter = boom;
String = boom;
beforeEach((req) => {
  req.removeHeader("X-A");
  req.setHeader("X-B", "2");
  req.setJson({ a: 1 });
  const a = {}; a.self = a;
  const b = {}; b.self = b;
  expect(a).toEqual(b);
  const n = Object.create(null); n.self = n;
  log("cyclic", n);
  expect(1).toBe(1);
});
"#,
        )
        .unwrap();
        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("prim.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_with_scripts(true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        let report = outcome.report.unwrap();
        assert!(first_error(&report).is_none(), "{}", report.format_text());
        assert!(outcome.response.is_ok());
        assert_eq!(report.logs.len(), 1);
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
beforeEach(() => {
  while (true) {
    crypto.sha256("payload");
  }
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("loop.http")).unwrap();
        let started = Instant::now();
        let outcome = run_outcome(
            ws.prepare_request_with_scripts(true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_err());
        assert_eq!(
            first_error(&outcome.report.unwrap()).unwrap().kind,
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
afterEach(() => {
  log("after-should-not-run");
});
"#,
        )
        .unwrap();
        ws.select(Path::new("skip.http")).unwrap();
        let outcome = run_outcome(ws.prepare_request_with_scripts(true).unwrap(), cancel);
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
beforeEach((req) => {
  req.setHeader("Accept", "application/json");
});

afterEach((res, req) => {
  log(`${req.method} ${req.url} -> ${res.status}`);
});

request("login", {
  after(res) {
    test("returns access token", () => {
      expect(res.status).toBe(200);
      expect(res.json().access_token).toBeType("string");
    });
    vars.set("token", res.json().access_token);
  },
});

request("create_user", {
  before(req) {
    req.setHeader("Authorization", `Bearer ${vars.require("token")}`);
    req.setJson({ name: "Ada", role: "admin" });
  },
  after(res) {
    test("returns created user", () => {
      expect(res.status).toBeOneOf([200, 201]);
      expect(res.json().id).toBeTruthy();
    });
    vars.set("last_user_id", res.json().id);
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
            ws.prepare_request_by_index_with_scripts(0, true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(login_outcome.response.unwrap().status, 200);
        let login_report = login_outcome.report.unwrap();
        assert_eq!(login_report.passed_count(), 1);
        assert_eq!(login_report.failed_test_count(), 0);
        ws.apply_script_overlay_in_session(ws.session_generation(), &root, &login_outcome.overlay)
            .unwrap();
        assert_eq!(
            ws.script_vars()
                .as_values_ref()
                .get("token")
                .map(String::as_str),
            Some("tok-abc-123")
        );

        // 2. Run create_user using token set by login
        let create_outcome = run_outcome(
            ws.prepare_request_by_index_with_scripts(1, true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(create_outcome.response.unwrap().status, 201);
        let create_report = create_outcome.report.unwrap();
        assert_eq!(create_report.passed_count(), 1);
        assert_eq!(create_report.failed_test_count(), 0);
        ws.apply_script_overlay_in_session(ws.session_generation(), &root, &create_outcome.overlay)
            .unwrap();
        assert_eq!(
            ws.script_vars()
                .as_values_ref()
                .get("last_user_id")
                .map(String::as_str),
            Some("usr_42")
        );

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
beforeEach((req) => {
  // Burn some JS jumps right before HTTP so the interrupt counter is near a check.
  let n = 0;
  for (let i = 0; i < 9500; i++) n += i;
  req.setHeader("X-N", String(n));
});

afterEach((res) => {
  test("ran after slow http", () => {
    expect(res.status).toBe(200);
    expect(res.json().ok).toBe(true);
  });
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("slow.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_by_index_with_scripts(0, true).unwrap(),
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
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(
            dir.path().join("env/dev.env"),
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
request("abort_req", {
  before(req) {
    vars.set("staged_token", "staged-secret-7777");
    req.abort("leak " + vars.require("api_secret") + " and " + vars.require("staged_token"));
  },
});

request("after_err", {
  after(res) {
    const s = vars.require("api_secret");
    test("check " + s, () => {
      expect(s).toBe("other");
    });
    expect(s).toBe("nope");
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        ws.select(Path::new("mask.http")).unwrap();

        // 1. Aborted before-hook masks both env secret and staged secret in abort, hook error, and outcome err.
        let abort_outcome = run_outcome(
            ws.prepare_request_by_index_with_scripts(0, true).unwrap(),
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
            ws.prepare_request_by_index_with_scripts(1, true).unwrap(),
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
beforeEach((req) => {
  const beforeUnset = vars.get("token");
  vars.unset("token");
  const afterUnset = vars.get("token");
  const wrapped = vars.get("wrapped");
  req.setHeader("X-Before", String(beforeUnset));
  req.setHeader("X-After", String(afterUnset));
  req.setHeader("X-Wrapped", String(wrapped));
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.set_environment(Some(PathBuf::from("env/dev.env")))
            .unwrap();
        let root = ws.root().unwrap().to_path_buf();
        ws.apply_script_overlay_in_session(
            ws.session_generation(),
            &root,
            &[OverlayOp::Set {
                name: "token".into(),
                value: "from-script".into(),
            }],
        )
        .unwrap();
        ws.select(Path::new("unset.http")).unwrap();

        let outcome = run_outcome(
            ws.prepare_request_by_index_with_scripts(0, true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(outcome.response.unwrap().status, 200);
        let received = server.received();
        assert_eq!(received.header("x-before"), Some("from-script"));
        assert_eq!(received.header("x-after"), Some("from-env"));
        assert_eq!(received.header("x-wrapped"), Some("W:from-env"));
    }

    #[test]
    fn scripts_see_null_body_for_binary_and_set_body_overrides_literally() {
        let server1 = TestServer::start(200, "text/plain", "ok").unwrap();
        let server2 = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("payload.bin"), b"BIN_PAYLOAD").unwrap();
        fs::write(
            root.join("upload.http"),
            format!(
                "### Binary keep\n# @name bin_keep\nPOST {0}/keep\nContent-Type: application/octet-stream\n\n< ./payload.bin\n\
                 ### Binary override\n# @name bin_override\nPOST {1}/override\nContent-Type: text/plain\n\n< ./payload.bin\n\
                 ### Binary abort\n# @name bin_abort\nPOST {0}/abort\n\n< ./missing.bin\n",
                server1.url, server2.url
            ),
        )
        .unwrap();
        fs::write(
            root.join("upload.http.js"),
            r#"
request("bin_keep", {
  before(req) {
    expect(req.body).toBe(null);
    req.setHeader("X-Signed", "yes");
  },
});

request("bin_override", {
  before(req) {
    expect(req.body).toBe(null);
    req.setBody("< ./payload.bin");
  },
});

request("bin_abort", {
  before(req) {
    req.abort("stop before reading missing file");
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(root).unwrap();
        ws.select(Path::new("upload.http")).unwrap();

        // 1. Header added in `before`, binary body sent intact.
        let out1 = run_outcome(
            ws.prepare_request_by_index_with_scripts(0, true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(out1.response.unwrap().status, 200);
        let rec1 = server1.received();
        assert_eq!(rec1.header("x-signed"), Some("yes"));
        assert_eq!(rec1.body, "BIN_PAYLOAD");

        // 2. `req.setBody("< ./payload.bin")` sends literal text, never reads disk.
        let out2 = run_outcome(
            ws.prepare_request_by_index_with_scripts(1, true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(out2.response.unwrap().status, 200);
        let rec2 = server2.received();
        assert_eq!(rec2.body, "< ./payload.bin");

        // 3. `req.abort()` stops before touching missing `< ./missing.bin`.
        let out3 = run_outcome(
            ws.prepare_request_by_index_with_scripts(2, true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(out3.response.is_err());
        let report = out3.report.unwrap();
        assert_eq!(
            report.hooks.last().unwrap().error.as_ref().unwrap().kind,
            ScriptErrorKind::Aborted
        );
    }

    #[test]
    fn multipart_content_type_mutation_in_before_hook_is_validated() {
        let server_ok = TestServer::start(200, "text/plain", "ok").unwrap();
        let server_override = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        let multipart_block = |title: &str, id: &str, url: &str| {
            format!(
                "### {title}\n# @name {id}\nPOST {url}\n\
                 Content-Type: multipart/form-data; boundary=B1\n\n\
                 --B1\nContent-Disposition: form-data; name=\"field\"\n\nhello\n--B1--\n"
            )
        };
        fs::write(
            root.join("multi.http"),
            format!(
                "{}{}{}{}",
                multipart_block("Keep", "keep", &format!("{}/keep", server_ok.url)),
                multipart_block("Bad CT", "bad_ct", "http://127.0.0.1:1/bad-ct"),
                multipart_block("Bad Boundary", "bad_boundary", "http://127.0.0.1:1/bad-b"),
                multipart_block(
                    "Override Body",
                    "override_body",
                    &format!("{}/override", server_override.url)
                ),
            ),
        )
        .unwrap();
        fs::write(
            root.join("multi.http.js"),
            r#"
request("keep", {
  before(req) {
    req.setHeader("X-Auth", "ok");
  },
});

request("bad_ct", {
  before(req) {
    req.setHeader("Content-Type", "application/json");
  },
});

request("bad_boundary", {
  before(req) {
    req.setHeader("Content-Type", "multipart/form-data; boundary=WRONG");
  },
});

request("override_body", {
  before(req) {
    req.setHeader("Content-Type", "application/json");
    req.setBody('{"replaced":true}');
  },
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(root).unwrap();
        ws.select(Path::new("multi.http")).unwrap();

        // 1. Adding an unrelated header keeps multipart framing intact.
        let out_keep = run_outcome(
            ws.prepare_request_by_index_with_scripts(0, true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(out_keep.response.unwrap().status, 200);
        let rec_keep = server_ok.received();
        assert_eq!(rec_keep.header("x-auth"), Some("ok"));
        assert!(rec_keep.body.starts_with("--B1\r\n"));

        // 2. Changing Content-Type without replacing body fails before sending.
        let out_bad_ct = run_outcome(
            ws.prepare_request_by_index_with_scripts(1, true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        let err_ct = format!("{:#}", out_bad_ct.response.unwrap_err());
        assert!(err_ct.contains("expected boundary 'B1'"), "{err_ct}");

        // 3. Changing boundary parameter without replacing body fails before sending.
        let out_bad_b = run_outcome(
            ws.prepare_request_by_index_with_scripts(2, true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        let err_b = format!("{:#}", out_bad_b.response.unwrap_err());
        assert!(
            err_b.contains("does not match prepared body boundary 'B1'"),
            "{err_b}"
        );

        // 4. Changing Content-Type AND replacing body with req.setBody succeeds.
        let out_override = run_outcome(
            ws.prepare_request_by_index_with_scripts(3, true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(out_override.response.unwrap().status, 200);
        let rec_override = server_override.received();
        assert_eq!(
            rec_override.header("content-type"),
            Some("application/json")
        );
        assert_eq!(rec_override.body, r#"{"replaced":true}"#);
    }

    #[test]
    fn catalog_matches_runtime_prelude_api_surface() {
        use crate::script::catalog::{ApiReceiver, all_api_docs};
        use std::collections::BTreeSet;

        let server = TestServer::start(200, "application/json", r#"{"ok":true}"#).unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("api.http"),
            format!("### Check\nGET {}/check\n", server.url),
        )
        .unwrap();
        fs::write(
            dir.path().join("api.http.js"),
            r#"
afterEach((res, req, ctx) => {
  const keys = (o) => Object.getOwnPropertyNames(o).sort();
  vars.set("surface", JSON.stringify({
    req: keys(req),
    res: keys(res),
    ctx: keys(ctx),
    vars: keys(vars),
    crypto: keys(crypto),
    base64: keys(base64),
    url: keys(url),
    console: keys(console),
    reqdeck: keys(reqdeck),
    expect: keys(expect(1)),
  }));
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("api.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_by_index_with_scripts(0, true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_ok());
        let surface_json = outcome
            .overlay
            .iter()
            .find_map(|op| match op {
                OverlayOp::Set { name, value } if name == "surface" => Some(value.as_str()),
                _ => None,
            })
            .expect("surface variable must be set");
        let runtime: serde_json::Value = serde_json::from_str(surface_json).unwrap();

        for (key, receiver) in [
            ("req", ApiReceiver::Req),
            ("res", ApiReceiver::Res),
            ("ctx", ApiReceiver::Ctx),
            ("vars", ApiReceiver::Vars),
            ("crypto", ApiReceiver::Crypto),
            ("base64", ApiReceiver::Base64),
            ("url", ApiReceiver::Url),
            ("console", ApiReceiver::Console),
            ("reqdeck", ApiReceiver::ReqDeck),
            ("expect", ApiReceiver::Expect),
        ] {
            let runtime_names: BTreeSet<&str> = runtime[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect();
            let catalog_names: BTreeSet<&str> = all_api_docs()
                .iter()
                .filter(|doc| doc.receiver == receiver)
                .map(|doc| doc.name)
                .collect();
            assert_eq!(
                catalog_names, runtime_names,
                "catalog drift detected for `{key}`"
            );
        }
    }

    #[test]
    fn test_assertions_with_resource_error_substrings_are_recorded_as_failures() {
        let server = TestServer::start(
            200,
            "text/plain",
            "out of memory; stack overflow; maximum call stack; interrupted",
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("api.http"),
            format!("### Check\nGET {}/check\n", server.url),
        )
        .unwrap();
        fs::write(
            dir.path().join("api.http.js"),
            r#"
afterEach((res) => {
  vars.set("kept", "yes");
  test("no OOM", () => expect(res.text()).not.toContain("out of memory"));
  test("no stack overflow", () => expect(res.text()).not.toContain("stack overflow"));
  test("no call stack", () => expect(res.text()).not.toContain("maximum call stack"));
  test("interrupted literal", () => fail("interrupted"));
  test("still runs", () => expect(res.status).toBe(200));
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("api.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_by_index_with_scripts(0, true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_ok());
        let report = outcome.report.as_ref().expect("script report");
        assert!(
            report.hooks.iter().all(|h| h.error.is_none()),
            "expected no hook errors, got: {:?}",
            report.hooks
        );
        let summary: Vec<(&str, bool)> = report
            .tests
            .iter()
            .map(|t| (t.name.as_str(), t.passed))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("no OOM", false),
                ("no stack overflow", false),
                ("no call stack", false),
                ("interrupted literal", false),
                ("still runs", true),
            ]
        );
        assert!(
            outcome
                .overlay
                .iter()
                .any(|op| matches!(op, OverlayOp::Set { name, value } if name == "kept" && value == "yes")),
            "expected vars.set to commit, got: {:?}",
            outcome.overlay
        );
    }

    #[test]
    fn test_real_resource_errors_still_escape_test_block() {
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("api.http"),
            format!("### Check\nGET {}/check\n", server.url),
        )
        .unwrap();
        fs::write(
            dir.path().join("api.http.js"),
            r#"
afterEach(() => {
  vars.set("rolled_back", "1");
  test("overflow", () => {
    function recurse() { return recurse(); }
    recurse();
  });
  test("never reached", () => expect(true).toBe(true));
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("api.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_by_index_with_scripts(0, true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(outcome.response.is_ok());
        let report = outcome.report.as_ref().expect("script report");
        assert!(
            report.tests.is_empty(),
            "fatal stack overflow should escape test() without recording tests: {:?}",
            report.tests
        );
        let after_hook = report
            .hooks
            .iter()
            .find(|h| h.phase == HookPhase::AfterEach)
            .expect("afterEach hook entry");
        assert_eq!(
            after_hook.error.as_ref().map(|e| e.kind),
            Some(ScriptErrorKind::StackOverflow)
        );
        assert!(
            outcome.overlay.is_empty(),
            "expected vars.set to roll back on fatal hook error, got: {:?}",
            outcome.overlay
        );
    }

    #[test]
    fn req_json_parses_fresh_object_and_tracks_body_updates() {
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("api.http"),
            format!(
                "POST {}\nContent-Type: application/json\n\n{{\"count\":1}}\n",
                server.url
            ),
        )
        .unwrap();
        fs::write(
            dir.path().join("api.http.js"),
            r#"
beforeEach((req) => {
  const first = req.json();
  first.count = 99;
  const second = req.json();
  expect(second.count).toBe(1);
  req.setBody('{"count":2}');
  const third = req.json();
  expect(third.count).toBe(2);
  vars.set("count", String(third.count));
});
"#,
        )
        .unwrap();

        let mut ws = Workspace::default();
        ws.open(dir.path()).unwrap();
        ws.select(Path::new("api.http")).unwrap();
        let outcome = run_outcome(
            ws.prepare_request_by_index_with_scripts(0, true).unwrap(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(
            outcome.response.is_ok(),
            "unexpected error: {:?}",
            outcome.response
        );
        let report = outcome.report.as_ref().expect("script report");
        assert!(
            !report.has_hook_error(),
            "unexpected hook error: {:?}",
            report.hooks
        );
        assert!(outcome.overlay.contains(&OverlayOp::Set {
            name: "count".into(),
            value: "2".into(),
        }));
    }
}
