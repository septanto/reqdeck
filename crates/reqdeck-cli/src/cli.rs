use crate::{
    output::{self, OutputOptions},
    trust,
};
use clap::{Args, Parser, Subcommand};
use reqdeck_core::{
    fs_safe,
    runner::{
        RunResult, Runner, ScriptPolicy, Selector, SidecarRefusedError, StepProgress, StepResult,
        StepStatus,
    },
};
use std::{
    ffi::OsString,
    io::Write,
    num::NonZeroUsize,
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
};

pub const EXIT_OK: u8 = 0;
pub const EXIT_FAILURE: u8 = 1;
pub const EXIT_USAGE_OR_CONFIG: u8 = 2;
pub const EXIT_TRANSPORT: u8 = 3;
pub const EXIT_CANCELLED: u8 = 130;

#[derive(Parser, Debug)]
#[command(
    name = "reqdeck-cli",
    version,
    about = "Run ReqDeck .http requests from the terminal, CI, or an AI agent"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// List requests in the workspace or a single .http file
    List(ListArgs),
    /// List available env/*.env environments in the workspace
    Envs(EnvsArgs),
    /// Run one, several, or all requests in a .http file
    Run(RunArgs),
}

#[derive(Args, Debug)]
struct ListArgs {
    /// Workspace-relative .http file (omit to scan the whole workspace)
    file: Option<PathBuf>,
    /// Workspace directory (defaults to the current directory)
    #[arg(long, default_value = ".")]
    workspace: PathBuf,
    /// Emit a single JSON document on stdout
    #[arg(long)]
    json: bool,
}

#[derive(Args, Debug)]
struct EnvsArgs {
    /// Workspace directory (defaults to the current directory)
    #[arg(long, default_value = ".")]
    workspace: PathBuf,
    /// Emit a single JSON document on stdout
    #[arg(long)]
    json: bool,
}

#[derive(Args, Debug)]
struct RunArgs {
    /// Workspace-relative .http file to execute
    file: PathBuf,
    /// Select request(s) by `# @name` or `###` title (repeatable; runs in given order)
    #[arg(long = "name", conflicts_with = "indexes")]
    names: Vec<String>,
    /// Select request(s) by 1-based index (repeatable; runs in given order)
    #[arg(long = "index", conflicts_with = "names")]
    indexes: Vec<NonZeroUsize>,
    /// Environment name (`dev`) or path (`env/dev.env`); always explicit
    #[arg(long = "env")]
    environment: Option<String>,
    /// Workspace directory (defaults to the current directory)
    #[arg(long, default_value = ".")]
    workspace: PathBuf,
    /// Allow sidecar `.http.js` scripts for this run only (never persisted)
    #[arg(long, conflicts_with = "no_scripts")]
    allow_scripts: bool,
    /// Skip sidecar `.http.js` scripts with a warning
    #[arg(long, conflicts_with = "allow_scripts")]
    no_scripts: bool,
    /// Exit with code 1 if any HTTP response has status >= 400
    #[arg(long)]
    fail_on_http_error: bool,
    /// Emit a single JSON document on stdout
    #[arg(long)]
    json: bool,
    /// Cap each printed response body to BYTES (chaining always uses the full body)
    #[arg(long, value_name = "BYTES")]
    max_body: Option<usize>,
    /// Do not mask known secrets or redact sensitive headers in diagnostics/output
    #[arg(long)]
    show_secrets: bool,
}

pub fn run<I, T>(
    args: I,
    state_path: Option<PathBuf>,
    cancel: Arc<AtomicBool>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let parsed = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => {
            let code = if err.exit_code() == 0 {
                EXIT_OK
            } else {
                EXIT_USAGE_OR_CONFIG
            };
            let target: &mut dyn Write = if err.use_stderr() { stderr } else { stdout };
            let _ = write!(target, "{err}");
            return code;
        }
    };

    match parsed.command {
        Command::List(args) => run_list(args, stdout, stderr),
        Command::Envs(args) => run_envs(args, stdout, stderr),
        Command::Run(args) => run_requests(args, state_path, cancel, stdout, stderr),
    }
}

fn run_list(args: ListArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> u8 {
    let runner = match Runner::open(&args.workspace, ScriptPolicy::Refuse) {
        Ok(runner) => runner,
        Err(err) => {
            let _ = writeln!(stderr, "Error: {err:#}");
            return EXIT_USAGE_OR_CONFIG;
        }
    };
    let listing = match runner.list_requests(args.file.as_deref()) {
        Ok(listing) => listing,
        Err(err) => {
            let _ = writeln!(stderr, "Error: {err:#}");
            return EXIT_USAGE_OR_CONFIG;
        }
    };
    if let Err(err) = output::render_list(runner.root(), &listing, args.json, stdout, stderr) {
        let _ = writeln!(stderr, "Error: {err}");
        return EXIT_FAILURE;
    }
    EXIT_OK
}

fn run_envs(args: EnvsArgs, stdout: &mut dyn Write, stderr: &mut dyn Write) -> u8 {
    let runner = match Runner::open(&args.workspace, ScriptPolicy::Refuse) {
        Ok(runner) => runner,
        Err(err) => {
            let _ = writeln!(stderr, "Error: {err:#}");
            return EXIT_USAGE_OR_CONFIG;
        }
    };
    let envs = match runner.environments() {
        Ok(envs) => envs,
        Err(err) => {
            let _ = writeln!(stderr, "Error: {err:#}");
            return EXIT_USAGE_OR_CONFIG;
        }
    };
    if let Err(err) = output::render_envs(runner.root(), &envs, args.json, stdout) {
        let _ = writeln!(stderr, "Error: {err}");
        return EXIT_FAILURE;
    }
    EXIT_OK
}

fn run_requests(
    args: RunArgs,
    state_path: Option<PathBuf>,
    cancel: Arc<AtomicBool>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let canonical_root = match fs_safe::canonical_safe_root(&args.workspace) {
        Ok(root) => root,
        Err(err) => {
            let _ = writeln!(stderr, "Error: {err:#}");
            return EXIT_USAGE_OR_CONFIG;
        }
    };

    let policy = trust::resolve_script_policy(
        &canonical_root,
        state_path,
        args.allow_scripts,
        args.no_scripts,
    );

    let mut runner = match Runner::open(&canonical_root, policy) {
        Ok(runner) => runner,
        Err(err) => {
            let _ = writeln!(stderr, "Error: {err:#}");
            return EXIT_USAGE_OR_CONFIG;
        }
    };

    if let Some(env_name) = args.environment.as_deref()
        && let Err(err) = runner.set_environment(Some(env_name))
    {
        let _ = writeln!(stderr, "Error: {err:#}");
        return EXIT_USAGE_OR_CONFIG;
    }

    let selectors: Vec<Selector> = if !args.names.is_empty() {
        args.names.into_iter().map(Selector::Name).collect()
    } else {
        args.indexes
            .into_iter()
            .map(|idx| Selector::Index(idx.get()))
            .collect()
    };

    let show_secrets = args.show_secrets;
    let on_step = |step: &StepResult, progress: StepProgress| {
        // Progress is best effort: a closed stderr must not stop the run.
        let _ = output::render_progress(step, progress, show_secrets, stderr);
    };
    let result = match runner.run(&args.file, &selectors, &cancel, on_step) {
        Ok(result) => result,
        Err(err) => {
            if let Some(refused) = err.downcast_ref::<SidecarRefusedError>() {
                let _ = writeln!(
                    stderr,
                    "Error: sidecar script '{}' is not trusted for this workspace.\nPass --allow-scripts to run scripts for this invocation, or --no-scripts to skip them.",
                    fs_safe::format_posix_path(&refused.path)
                );
            } else {
                let _ = writeln!(stderr, "Error: {err:#}");
            }
            return EXIT_USAGE_OR_CONFIG;
        }
    };

    let opts = OutputOptions {
        json: args.json,
        max_body: args.max_body,
        show_secrets: args.show_secrets,
        fail_on_http_error: args.fail_on_http_error,
    };

    if let Err(err) = output::render_run(&result, &opts, stdout, stderr) {
        let _ = writeln!(stderr, "Error: {err}");
        return EXIT_FAILURE;
    }

    exit_code_for_run(&result, args.fail_on_http_error)
}

fn exit_code_for_run(result: &RunResult, fail_on_http_error: bool) -> u8 {
    if let Some(last) = result.steps.last() {
        match last.status {
            StepStatus::Passed => {}
            StepStatus::ChecksFailed | StepStatus::ScriptError | StepStatus::Aborted => {
                return EXIT_FAILURE;
            }
            StepStatus::PrepareError => return EXIT_USAGE_OR_CONFIG,
            StepStatus::TransportError => return EXIT_TRANSPORT,
            StepStatus::Cancelled => return EXIT_CANCELLED,
        }
    }
    if fail_on_http_error && output::has_http_error(result) {
        return EXIT_FAILURE;
    }
    EXIT_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use reqdeck_core::{state::StateStore, test_support::TestServer};
    use serde_json::Value;
    use std::{
        fs,
        io::{BufRead as _, BufReader},
        net::TcpListener,
        path::Path,
        thread,
    };

    struct CliResult {
        code: u8,
        stdout: String,
        stderr: String,
    }

    fn exec(args: &[&str], state_path: Option<PathBuf>) -> CliResult {
        exec_with_cancel(args, state_path, Arc::new(AtomicBool::new(false)))
    }

    fn exec_with_cancel(
        args: &[&str],
        state_path: Option<PathBuf>,
        cancel: Arc<AtomicBool>,
    ) -> CliResult {
        let mut full = Vec::with_capacity(args.len() + 1);
        full.push("reqdeck-cli");
        full.extend_from_slice(args);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(full, state_path, cancel, &mut out, &mut err);
        CliResult {
            code,
            stdout: String::from_utf8(out).expect("utf8 stdout"),
            stderr: String::from_utf8(err).expect("utf8 stderr"),
        }
    }

    fn serve_raw(raw_reply: Vec<u8>) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let _ = stream.write_all(&raw_reply);
        });
        (url, handle)
    }

    #[test]
    fn list_and_envs_text_and_json_work() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "base=http://localhost\n").unwrap();
        fs::write(dir.path().join("env/prod.env"), "base=https://prod\n").unwrap();
        fs::write(
            dir.path().join("users.http"),
            "### Get user\n# @name get_user\nGET {{base}}/users/1\n",
        )
        .unwrap();

        let ws = dir.path().to_str().unwrap();

        let envs_json = exec(&["envs", "--workspace", ws, "--json"], None);
        assert_eq!(envs_json.code, EXIT_OK);
        assert!(envs_json.stderr.is_empty());
        let parsed: Value = serde_json::from_str(&envs_json.stdout).unwrap();
        assert_eq!(parsed["schema_version"], 1);
        assert_eq!(parsed["environments"].as_array().unwrap().len(), 2);
        assert_eq!(parsed["environments"][0]["name"], "dev");
        assert_eq!(parsed["environments"][0]["path"], "env/dev.env");

        let list_json = exec(&["list", "--workspace", ws, "--json"], None);
        assert_eq!(list_json.code, EXIT_OK);
        let parsed: Value = serde_json::from_str(&list_json.stdout).unwrap();
        assert_eq!(parsed["schema_version"], 1);
        assert_eq!(parsed["requests"][0]["file"], "users.http");
        assert_eq!(parsed["requests"][0]["index"], 1);
        assert_eq!(parsed["requests"][0]["request_id"], "get_user");
        assert_eq!(parsed["requests"][0]["url"], "{{base}}/users/1");

        let list_text = exec(&["list", "users.http", "--workspace", ws], None);
        assert_eq!(list_text.code, EXIT_OK);
        assert!(list_text.stdout.contains("GET {{base}}/users/1"));
    }

    #[test]
    fn exit_codes_cover_success_http_error_check_prepare_transport_usage_and_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().to_str().unwrap();

        // 0: 500 passes by default; 1 with --fail-on-http-error (after running remaining steps).
        let s500 = TestServer::start(500, "text/plain", "err").unwrap();
        let s200 = TestServer::start(200, "text/plain", "ok").unwrap();
        fs::write(
            dir.path().join("status.http"),
            format!(
                "### Boom\nGET {}/a\n\n### Ok\nGET {}/b\n",
                s500.url, s200.url
            ),
        )
        .unwrap();
        let default_500 = exec(&["run", "status.http", "--workspace", ws], None);
        assert_eq!(default_500.code, EXIT_OK);

        let s500_b = TestServer::start(500, "text/plain", "err").unwrap();
        let s200_b = TestServer::start(200, "text/plain", "ok").unwrap();
        fs::write(
            dir.path().join("status2.http"),
            format!(
                "### Boom\nGET {}/a\n\n### Ok\nGET {}/b\n",
                s500_b.url, s200_b.url
            ),
        )
        .unwrap();
        let fail_500 = exec(
            &[
                "run",
                "status2.http",
                "--workspace",
                ws,
                "--fail-on-http-error",
                "--json",
            ],
            None,
        );
        assert_eq!(fail_500.code, EXIT_FAILURE);
        let json: Value = serde_json::from_str(&fail_500.stdout).unwrap();
        assert_eq!(json["passed"], false);
        assert_eq!(json["steps"].as_array().unwrap().len(), 2);

        // 1: failed test() check.
        let s_chk = TestServer::start(200, "text/plain", "ok").unwrap();
        fs::write(
            dir.path().join("check.http"),
            format!("### C\n# @name c\nGET {}/c\n", s_chk.url),
        )
        .unwrap();
        fs::write(
            dir.path().join("check.http.js"),
            "request('c', { after(res) { test('is 201', () => expect(res.status).toBe(201)); } });\n",
        )
        .unwrap();
        let check_fail = exec(
            &["run", "check.http", "--workspace", ws, "--allow-scripts"],
            None,
        );
        assert_eq!(check_fail.code, EXIT_FAILURE);
        assert!(check_fail.stdout.contains("FAIL is 201"));

        // 2: usage conflict (--name + --index), missing variable (PrepareError), bad env.
        let conflict = exec(
            &[
                "run",
                "status.http",
                "--workspace",
                ws,
                "--name",
                "Boom",
                "--index",
                "1",
            ],
            None,
        );
        assert_eq!(conflict.code, EXIT_USAGE_OR_CONFIG);

        fs::write(dir.path().join("prep.http"), "GET {{missing_var}}/x\n").unwrap();
        let prep = exec(&["run", "prep.http", "--workspace", ws], None);
        assert_eq!(prep.code, EXIT_USAGE_OR_CONFIG);

        let bad_env = exec(
            &["run", "prep.http", "--workspace", ws, "--env", "nope"],
            None,
        );
        assert_eq!(bad_env.code, EXIT_USAGE_OR_CONFIG);

        // 3: transport failure.
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_addr = closed.local_addr().unwrap();
        drop(closed);
        fs::write(
            dir.path().join("down.http"),
            format!("GET http://{closed_addr}/down\n"),
        )
        .unwrap();
        let transport = exec(&["run", "down.http", "--workspace", ws], None);
        assert_eq!(transport.code, EXIT_TRANSPORT);

        // 130: pre-cancelled run.
        let cancelled = exec_with_cancel(
            &["run", "down.http", "--workspace", ws],
            None,
            Arc::new(AtomicBool::new(true)),
        );
        assert_eq!(cancelled.code, EXIT_CANCELLED);
    }

    #[test]
    fn repeated_name_chaining_and_max_body_across_multibyte_utf8_and_binary() {
        // Multi-byte body ("a€🙂" + token) proves full body is used for chaining even with --max-body.
        let login_body = r#"{"emoji":"a€🙂","token":"chain-token-77"}"#;
        let s_login = TestServer::start(200, "application/json", login_body).unwrap();
        let s_user = TestServer::start(200, "text/plain", "a€🙂-tail").unwrap();

        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().to_str().unwrap();
        fs::write(
            dir.path().join("flow.http"),
            format!(
                concat!(
                    "### Skip me\n",
                    "GET http://127.0.0.1:1/never\n\n",
                    "### Login\n",
                    "# @name login\n",
                    "POST {}/login\n\n",
                    "### Get user\n",
                    "# @name get-user\n",
                    "GET {}/user\n",
                    "Authorization: Bearer {{{{login.response.body.$.token}}}}\n",
                ),
                s_login.url, s_user.url
            ),
        )
        .unwrap();

        // --max-body 3 splits inside '€' (bytes 1..4) in "a€🙂-tail": should cut cleanly to "a" (1 byte).
        let res = exec(
            &[
                "run",
                "flow.http",
                "--workspace",
                ws,
                "--name",
                "login",
                "--name",
                "get-user",
                "--max-body",
                "3",
                "--json",
            ],
            None,
        );
        assert_eq!(res.code, EXIT_OK, "stderr={}", res.stderr);
        assert_eq!(
            res.stderr,
            "[1/2] POST Login -> 200\n[2/2] GET Get user -> 200\n"
        );
        assert_eq!(
            s_user.received().header("authorization"),
            Some("Bearer chain-token-77")
        );

        let json: Value = serde_json::from_str(&res.stdout).unwrap();
        assert_eq!(json["schema_version"], 1);
        assert_eq!(json["passed"], true);
        assert_eq!(json["steps"].as_array().unwrap().len(), 2);
        let second = &json["steps"][1]["response"];
        assert_eq!(second["body"], "a");
        assert_eq!(second["body_encoding"], "utf8");
        assert_eq!(second["body_bytes"], "a€🙂-tail".len());
        assert_eq!(second["body_truncated"], true);

        // Non-UTF-8 binary body: base64 in JSON (truncated before base64) and safe summary in text.
        let raw_bytes = vec![0x89, 0x50, 0x4E, 0x47, 0xFF, 0x00, 0xFE];
        let s_bin = TestServer::start_bytes(200, "image/png", raw_bytes.clone()).unwrap();
        fs::write(
            dir.path().join("bin.http"),
            format!("### Img\nGET {}/img\n", s_bin.url),
        )
        .unwrap();
        let bin_json = exec(
            &[
                "run",
                "bin.http",
                "--workspace",
                ws,
                "--max-body",
                "4",
                "--json",
            ],
            None,
        );
        assert_eq!(bin_json.code, EXIT_OK);
        let parsed: Value = serde_json::from_str(&bin_json.stdout).unwrap();
        let resp = &parsed["steps"][0]["response"];
        assert_eq!(resp["body_encoding"], "base64");
        assert_eq!(resp["body_bytes"], raw_bytes.len());
        assert_eq!(resp["body_truncated"], true);
        assert_eq!(
            resp["body"],
            base64::engine::general_purpose::STANDARD.encode(&raw_bytes[..4])
        );

        let s_bin_text = TestServer::start_bytes(200, "image/png", raw_bytes).unwrap();
        fs::write(
            dir.path().join("bin2.http"),
            format!("### Img\nGET {}/img\n", s_bin_text.url),
        )
        .unwrap();
        let bin_text = exec(&["run", "bin2.http", "--workspace", ws], None);
        assert_eq!(bin_text.code, EXIT_OK);
        assert!(
            bin_text
                .stdout
                .contains("<binary body: 7 bytes, content-type: image/png>"),
            "stdout={}",
            bin_text.stdout
        );
    }

    #[test]
    fn masks_secrets_and_redacts_sensitive_headers_unless_show_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().to_str().unwrap();
        fs::create_dir(dir.path().join("env")).unwrap();

        let reply = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nSet-Cookie: sid=cookie-secret-99\r\nX-Echo: env-secret-42\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec();
        let (url1, h1) = serve_raw(reply.clone());
        let (url2, h2) = serve_raw(reply);

        fs::write(
            dir.path().join("env/dev.env"),
            format!("base={url1}\napi_token=env-secret-42\n"),
        )
        .unwrap();
        fs::write(
            dir.path().join("secret.http"),
            "### Secret\nGET {{base}}/p?k={{api_token}}\n",
        )
        .unwrap();

        let masked = exec(
            &[
                "run",
                "secret.http",
                "--workspace",
                ws,
                "--env",
                "dev",
                "--json",
            ],
            None,
        );
        h1.join().unwrap();
        assert_eq!(masked.code, EXIT_OK);
        assert!(
            !masked.stdout.contains("env-secret-42"),
            "{}",
            masked.stdout
        );
        assert!(
            !masked.stdout.contains("cookie-secret-99"),
            "{}",
            masked.stdout
        );
        let parsed: Value = serde_json::from_str(&masked.stdout).unwrap();
        assert_eq!(parsed["steps"][0]["url"], format!("{url1}/p?k=***"));

        // With --show-secrets, URL and headers are shown unmasked.
        fs::write(
            dir.path().join("env/dev.env"),
            format!("base={url2}\napi_token=env-secret-42\n"),
        )
        .unwrap();
        let shown = exec(
            &[
                "run",
                "secret.http",
                "--workspace",
                ws,
                "--env",
                "dev",
                "--show-secrets",
                "--json",
            ],
            None,
        );
        h2.join().unwrap();
        assert_eq!(shown.code, EXIT_OK);
        assert!(shown.stdout.contains("env-secret-42"), "{}", shown.stdout);
        assert!(
            shown.stdout.contains("cookie-secret-99"),
            "{}",
            shown.stdout
        );
    }

    #[test]
    fn failed_check_past_the_report_limit_still_fails_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().to_str().unwrap();
        fs::write(
            dir.path().join("many.http.js"),
            "afterEach(() => {\n  for (let i = 0; i < 300; i += 1) test('t' + i, () => {});\n  test('bad', () => expect(1).toBe(2));\n});\n",
        )
        .unwrap();
        let run_many = |extra: &[&str]| {
            let server = TestServer::start(200, "text/plain", "ok").unwrap();
            fs::write(
                dir.path().join("many.http"),
                format!("GET {}/m\n", server.url),
            )
            .unwrap();
            let mut args = vec!["run", "many.http", "--workspace", ws, "--allow-scripts"];
            args.extend_from_slice(extra);
            exec(&args, None)
        };

        let text = run_many(&[]);
        assert_eq!(text.code, EXIT_FAILURE, "{}", text.stdout);
        assert!(text.stdout.contains("[300/301 checks passed]"));
        assert!(text.stdout.contains("44 passed, 1 failed"));

        let json = run_many(&["--json"]);
        assert_eq!(json.code, EXIT_FAILURE);
        let parsed: Value = serde_json::from_str(&json.stdout).unwrap();
        let step = &parsed["steps"][0];
        assert_eq!(parsed["passed"], false);
        assert_eq!(step["status"], "checks_failed");
        assert_eq!(step["checks_passed"], 300);
        assert_eq!(step["checks_failed"], 1);
        assert_eq!(step["checks_truncated"], true);
        assert_eq!(step["logs_truncated"], false);
    }

    #[test]
    fn progress_is_written_before_the_next_request_is_sent() {
        #[derive(Clone, Default)]
        struct SharedBuf(Arc<std::sync::Mutex<Vec<u8>>>);
        impl Write for SharedBuf {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let first = TestServer::start(200, "text/plain", "ok").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("p.http"),
            format!(
                "### One\nGET {}/1\n\n### Two\nGET http://{addr}/2\n",
                first.url
            ),
        )
        .unwrap();

        let mut stderr = SharedBuf::default();
        let seen = stderr.clone();
        // When the second request arrives, the first must already be reported.
        let second = thread::spawn(move || {
            drop(listener.accept().unwrap());
            String::from_utf8(seen.0.lock().unwrap().clone()).unwrap()
        });
        let ws = dir.path().to_str().unwrap();
        let code = run(
            ["reqdeck-cli", "run", "p.http", "--workspace", ws],
            None,
            Arc::new(AtomicBool::new(false)),
            &mut Vec::new(),
            &mut stderr,
        );
        assert_eq!(second.join().unwrap(), "[1/2] GET One -> 200\n");
        assert_eq!(code, EXIT_TRANSPORT);
        let all = String::from_utf8(stderr.0.lock().unwrap().clone()).unwrap();
        assert!(all.contains("[2/2] GET Two -> transport_error\n"), "{all}");
    }

    #[test]
    fn json_reports_script_errors_alongside_failed_checks() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().to_str().unwrap();
        let server = TestServer::start(200, "text/plain", "ok").unwrap();
        fs::write(dir.path().join("e.http"), format!("GET {}/e\n", server.url)).unwrap();
        fs::write(
            dir.path().join("e.http.js"),
            "afterEach(() => {\n  test('bad', () => expect(1).toBe(2));\n  throw new Error('hook-blew-up');\n});\n",
        )
        .unwrap();
        let res = exec(
            &[
                "run",
                "e.http",
                "--workspace",
                ws,
                "--allow-scripts",
                "--json",
            ],
            None,
        );
        assert_eq!(res.code, EXIT_FAILURE);
        let parsed: Value = serde_json::from_str(&res.stdout).unwrap();
        let step = &parsed["steps"][0];
        assert_eq!(step["status"], "checks_failed");
        let errors = step["script_errors"].as_array().unwrap();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0]["phase"], "afterEach");
        assert!(
            errors[0]["message"]
                .as_str()
                .unwrap()
                .contains("hook-blew-up")
        );
        assert_eq!(errors[0]["location"], "e.http.js:3");
    }

    #[test]
    fn url_encoded_secret_echoed_in_a_header_is_masked() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().to_str().unwrap();
        let (url, handle) = serve_raw(
            b"HTTP/1.1 302 Found\r\nLocation: /s?k=pa%20ss/w&rd\r\nX-Form: k=pa+ss%2Fw%26rd\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        );
        fs::create_dir(dir.path().join("env")).unwrap();
        fs::write(dir.path().join("env/dev.env"), "api_key=pa ss/w&rd\n").unwrap();
        fs::write(
            dir.path().join("s.http"),
            format!("GET {url}/s?k={{{{api_key}}}}\n"),
        )
        .unwrap();
        let res = exec(
            &["run", "s.http", "--workspace", ws, "--env", "dev", "--json"],
            None,
        );
        handle.join().unwrap();
        assert_eq!(res.code, EXIT_OK, "{}", res.stderr);
        assert!(!res.stdout.contains("ss/w"), "{}", res.stdout);
        assert!(!res.stdout.contains("ss%2Fw"), "{}", res.stdout);
        assert!(res.stdout.contains("/s?k=***"), "{}", res.stdout);
    }

    #[test]
    fn process_env_value_stays_masked_in_later_steps() {
        // Cargo sets this for tests, and its name does not look secret.
        let value = std::env::var("CARGO_PKG_NAME").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().to_str().unwrap();
        let first = TestServer::start(200, "text/plain", "ok").unwrap();
        let second = TestServer::start(200, "text/plain", "ok").unwrap();
        fs::write(
            dir.path().join("p.http"),
            format!(
                "### A\n# @name a\nGET {}/a\n\n### B\n# @name b\nGET {}/b?d={{{{foo}}}}\n",
                first.url, second.url
            ),
        )
        .unwrap();
        fs::write(
            dir.path().join("p.http.js"),
            "request('a', { after() { vars.set('foo', vars.env('CARGO_PKG_NAME')); } });\nrequest('b', { after() { console.log('foo is ' + vars.get('foo')); } });\n",
        )
        .unwrap();
        let args = [
            "run",
            "p.http",
            "--workspace",
            ws,
            "--allow-scripts",
            "--json",
        ];
        let res = exec(&args, None);
        assert_eq!(res.code, EXIT_OK, "{}", res.stdout);
        assert_eq!(second.received().path, format!("/b?d={value}"));
        assert!(!res.stdout.contains(&value), "{}", res.stdout);
        let parsed: Value = serde_json::from_str(&res.stdout).unwrap();
        assert_eq!(parsed["steps"][1]["logs"][0]["message"], "foo is ***");
    }

    #[test]
    fn script_trust_reads_state_without_modifying_it_and_json_stdout_stays_clean() {
        let dir = tempfile::tempdir().unwrap();
        let ws_path = dir.path().join("ws");
        fs::create_dir(&ws_path).unwrap();
        let ws = ws_path.to_str().unwrap();

        let state_path = dir.path().join("state.json");
        let mut seed = StateStore::with_storage_path(Some(state_path.clone()));
        seed.open_workspace(Path::new("/tmp/other-workspace"))
            .unwrap();
        seed.flush().unwrap();
        let state_before = fs::read(&state_path).unwrap();

        let s1 = TestServer::start(200, "text/plain", "ok").unwrap();
        fs::write(ws_path.join("a.http"), format!("### A\nGET {}/a\n", s1.url)).unwrap();
        fs::write(
            ws_path.join("a.http.js"),
            "beforeEach((req) => req.setHeader('X-Ran', 'yes'));\n",
        )
        .unwrap();

        // Untrusted workspace without flags exits 2 and names both flags.
        let refused = exec(
            &["run", "a.http", "--workspace", ws],
            Some(state_path.clone()),
        );
        assert_eq!(refused.code, EXIT_USAGE_OR_CONFIG);
        assert!(
            refused.stderr.contains("--allow-scripts"),
            "{}",
            refused.stderr
        );
        assert!(
            refused.stderr.contains("--no-scripts"),
            "{}",
            refused.stderr
        );
        assert_eq!(fs::read(&state_path).unwrap(), state_before);

        // --no-scripts skips sidecar, sends warning to stderr, keeps JSON stdout clean.
        let skipped = exec(
            &["run", "a.http", "--workspace", ws, "--no-scripts", "--json"],
            Some(state_path.clone()),
        );
        assert_eq!(skipped.code, EXIT_OK);
        assert!(
            skipped.stderr.contains("Skipped sidecar script"),
            "{}",
            skipped.stderr
        );
        let parsed: Value = serde_json::from_str(&skipped.stdout).unwrap();
        assert_eq!(parsed["passed"], true);
        assert_eq!(s1.received().header("x-ran"), None);
        assert_eq!(fs::read(&state_path).unwrap(), state_before);

        // --allow-scripts runs once and does NOT persist trust to state.json.
        let s2 = TestServer::start(200, "text/plain", "ok").unwrap();
        fs::write(ws_path.join("a.http"), format!("### A\nGET {}/a\n", s2.url)).unwrap();
        let allowed = exec(
            &["run", "a.http", "--workspace", ws, "--allow-scripts"],
            Some(state_path.clone()),
        );
        assert_eq!(allowed.code, EXIT_OK);
        assert_eq!(s2.received().header("x-ran"), Some("yes"));
        assert_eq!(fs::read(&state_path).unwrap(), state_before);

        // Pre-trusted workspace in state.json runs without --allow-scripts and leaves state.json untouched.
        let mut trust_store = StateStore::with_storage_path(Some(state_path.clone()));
        trust_store.trust_workspace(&ws_path);
        trust_store.flush().unwrap();
        let trusted_state_bytes = fs::read(&state_path).unwrap();

        let s3 = TestServer::start(200, "text/plain", "ok").unwrap();
        fs::write(ws_path.join("a.http"), format!("### A\nGET {}/a\n", s3.url)).unwrap();
        let trusted_run = exec(
            &["run", "a.http", "--workspace", ws],
            Some(state_path.clone()),
        );
        assert_eq!(trusted_run.code, EXIT_OK);
        assert_eq!(s3.received().header("x-ran"), Some("yes"));
        assert_eq!(fs::read(&state_path).unwrap(), trusted_state_bytes);
    }
}
