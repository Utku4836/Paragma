//! Real CLI and curl, synthetic API and disposable project. A broken
//! request never falls back to an external endpoint or the user's keys.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const KEY: &str = "synthetic-local-test-key";

struct Harness {
    tmp: TempDir,
    endpoint: String,
}

fn serve(steps: Vec<(&'static str, u16, Value)>) -> (Harness, std::thread::JoinHandle<Vec<Value>>) {
    serve_observed(steps, |_, _| {}, None)
}

fn serve_observed(
    steps: Vec<(&'static str, u16, Value)>,
    observe: impl Fn(usize, &Path) + Send + 'static,
    done: Option<mpsc::Receiver<()>>,
) -> (Harness, std::thread::JoinHandle<Vec<Value>>) {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/decisions", socket.local_addr().unwrap());
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let server = std::thread::spawn(move || {
        let mut bodies = Vec::new();
        for (i, (prefix, status, answer)) in steps.into_iter().enumerate() {
            let start = Instant::now();
            let mut stream = loop {
                if let Ok((stream, _)) = socket.accept() {
                    break stream;
                }
                assert!(start.elapsed() < Duration::from_secs(10), "missing {prefix}");
                std::thread::sleep(Duration::from_millis(5));
            };
            // Windows may inherit the listener's nonblocking mode on accept.
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut input = BufReader::new(&stream);
            let mut header = String::new();
            while !header.ends_with("\r\n\r\n") {
                assert!(input.read_line(&mut header).unwrap() > 0);
            }
            assert!(header.starts_with(prefix), "{header}");
            assert!(header.contains(KEY));
            let len = header.lines().find_map(|s| s.strip_prefix("Content-Length: ")).unwrap_or("0").parse().unwrap();
            let mut body = vec![0; len];
            input.read_exact(&mut body).unwrap();
            if !body.is_empty() {
                bodies.push(serde_json::from_slice(&body).unwrap());
            }
            observe(i, &root);
            let data = answer.to_string();
            write!(stream, "HTTP/1.1 {status} Reply\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{data}",data.len()).unwrap();
        }
        if let Some(done) = done {
            let start = Instant::now();
            loop {
                assert!(socket.accept().is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock));
                match done.try_recv() {
                    Ok(()) | Err(mpsc::TryRecvError::Disconnected) => break,
                    Err(mpsc::TryRecvError::Empty) => {
                        assert!(start.elapsed() < Duration::from_secs(10), "command did not finish");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
            }
        }
        bodies
    });
    (Harness { tmp, endpoint }, server)
}

impl Harness {
    fn pg(&self, args: &[&str]) -> String {
        self.pg_with_env(args, &[])
    }

    fn pg_with_env(&self, args: &[&str], env: &[(&str, &str)]) -> String {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_pg"));
        cmd.env_clear();
        for key in ["PATH", "SystemRoot", "WINDIR", "PATHEXT", "COMSPEC"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        cmd.current_dir(self.tmp.path())
            .env("PARAGMA_NO_SYNC", "1")
            .env("USERPROFILE", self.tmp.path())
            .env("TEMP", self.tmp.path())
            .env("TMP", self.tmp.path())
            .env("PARAGMA_HOME", self.tmp.path())
            .env("PARAGMA_LOOK", "off")
            .env("PARAGMA_TEND_INLINE", "1")
            .env("PARAGMA_DECIDE_URL", &self.endpoint)
            .env("HOME", self.tmp.path())
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1");
        let mut child = cmd
            .envs(env.iter().copied())
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if args.contains(&"--autonomy-key") {
            writeln!(child.stdin.take().unwrap(), "{KEY}").unwrap();
        }
        let out = child.wait_with_output().unwrap();
        let msg = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(!msg.contains(KEY));
        assert!(out.status.success(), "{msg}");
        msg
    }
}

fn probe() -> Value {
    json!({"answers":{"t":{"noul":0.99},"kind":{"probabilities":{"note":0.95,"step":0.05}}}})
}

#[test]
fn interrupted_key_update_pauses_decision_and_supports_local_reset() {
    let (finish, done) = mpsc::channel();
    let (cli, server) = serve_observed(Vec::new(), |_, _| {}, Some(done));
    let config = cli.tmp.path().join("config.toml");
    std::fs::write(&config, "[autonomy]\nmode = \"off\"\nbinding_pending = \"on\"\n[sees]\nwrites = off\ncode = off\n")
        .unwrap();
    let env = [("PARAGMA_AUTONOMY", "now"), ("GEMINI_API_KEY", KEY)];
    let status = cli.pg_with_env(&["setup", "--autonomy", "status"], &env);
    assert!(status.contains("autonomous mode: off") && status.contains("pg setup --autonomy off --allow none"));
    assert!(status.contains("key: paused"));
    cli.pg_with_env(&["open", "demo", "--step", "Review harbor guide"], &env);
    cli.pg_with_env(TEND, &env);
    cli.pg_with_env(&["setup", "--autonomy", "off", "--allow", "none"], &env);
    let text = std::fs::read_to_string(config).unwrap();
    assert!(!text.contains("binding_pending") && text.contains("mode = \"off\""));
    assert!(text.contains("writes = off") && text.contains("code = off"));
    finish.send(()).unwrap();
    assert!(server.join().unwrap().is_empty());
}

#[test]
fn setup_selects_newest_verified_not_newest_listed_and_status_is_local() {
    let (cli, server) = serve(vec![
        (
            "GET /models?pageSize=1000",
            200,
            json!({"models":[{"name":"models/gemini-decision-1"},{"name":"models/gemini-decision-2"},{"name":"models/gemini-decision-10"}]}),
        ),
        ("POST /decisions", 403, json!({"error":KEY})),
        ("POST /decisions", 200, probe()),
    ]);
    let msg = cli.pg(&["setup", "--autonomy-key", "-", "--provider", "gemini"]);
    assert!(msg.contains("gemini-decision-2 answered"), "{msg}");
    let bodies = server.join().unwrap();
    assert_eq!(bodies[0]["model"], "gemini-decision-10");
    assert_eq!(bodies[1]["model"], "gemini-decision-2");
    assert_eq!(bodies[1]["input"], "ok");
    let msg = cli.pg(&["setup", "--autonomy", "status"]);
    assert!(msg.contains("gemini-decision-2 (auto, newer model declined"), "{msg}");
}

#[test]
fn setup_preserves_pin_and_rejects_malformed_answers() {
    let (cli, server) = serve(vec![
        ("POST /decisions", 200, probe()),
        ("POST /decisions", 200, json!({"answers":{"t":{"noul":2.0},"kind":{"probabilities":{"unknown":0.9}}}})),
    ]);
    cli.pg(&["setup", "--autonomy-key", "-", "--model", "gemini-decision-1"]);
    let msg = cli.pg(&["setup", "--autonomy-key", "-", "--provider", "gemini"]);
    assert!(msg.contains("invalid Decision answer"), "{msg}");
    assert!(msg.contains("gemini-decision-1 (pinned)"));
    for body in server.join().unwrap() {
        assert_eq!(body["model"], "gemini-decision-1");
    }
}

#[test]
fn openrouter_uses_decision_catalogue_and_state() {
    let (cli, server) = serve(vec![
        ("GET /models?output_modalities=decisions", 200, json!({"data":[{"id":"typesafe/jev-1.14"}]})),
        ("POST /decisions", 200, probe()),
    ]);
    let msg = cli.pg(&["setup", "--provider", "openrouter", "--autonomy-key", "-"]);
    assert!(msg.contains("typesafe/jev-1.14 answered"), "{msg}");
    let bodies = server.join().unwrap();
    assert_eq!(bodies[0]["state"], "ok");
    assert!(bodies[0].get("input").is_none());
}

#[test]
fn denied_catalogue_does_not_guess_or_echo_provider_errors() {
    let (cli, server) = serve(vec![("GET /models", 401, json!({"error":KEY}))]);
    let msg = cli.pg(&["setup", "--autonomy-key", "-"]);
    assert!(msg.contains("HTTP 401") && msg.contains("not verified yet"), "{msg}");
    assert!(server.join().unwrap().is_empty());
}

const NOTE: &str = "Collect nightly metrics";
const WRITE: &[&str] = &["-p", "demo", "write", NOTE];
const TEND: &[&str] = &["-p", "demo", "tend"];

impl Harness {
    fn project(&self) -> std::path::PathBuf {
        self.tmp.path().join("projects/demo")
    }

    fn layered(&self) {
        std::fs::create_dir_all(self.project().join(".pg")).unwrap();
        self.pg(&[
            "setup",
            "--autonomy-key",
            "-",
            "--model",
            "test-worker",
            "--autonomy",
            "on",
            "--allow",
            "writes",
            "--orchestration",
            "on",
            "--job-off",
            "tidy,scan",
        ]);
        let config = self.tmp.path().join("config.toml");
        let text = std::fs::read_to_string(&config).unwrap();
        std::fs::write(config, text.replace("review_model = \"\"", "review_model = \"test-reviewer\"")).unwrap();
    }

    fn state(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.project().join(".pg/state.db")).unwrap()
    }

    fn stage(&self) -> String {
        self.state().query_row("SELECT status FROM decide_ledger WHERE job = 'sort'", [], |r| r.get(0)).unwrap()
    }

    fn clear_pause(&self) {
        self.state().execute("DELETE FROM meta WHERE key='decide:pause'", []).unwrap();
    }
}

fn work() -> Value {
    json!({"answers":{"kind":{"probabilities":{"step":0.99,"note":0.01}}},"usage":{"total_input_tokens":17}})
}

fn approved() -> Value {
    json!({"answers":{"a1":{"noul":0.97},"m1":{"noul":0.01}},"usage":{"input_tokens":23}})
}

fn revoke_writes(root: &Path) {
    let config = root.join("config.toml");
    let old = std::fs::read_to_string(&config).unwrap();
    assert!(old.contains("writes = on"));
    std::fs::write(config, old.replace("writes = on", "writes = off")).unwrap();
}

#[test]
fn interrupted_reviewer_resumes_without_repeating_the_worker_and_applies_once() {
    let (cli, server) = serve(vec![
        ("POST /decisions", 200, probe()),
        ("POST /decisions", 200, work()),
        ("POST /decisions", 503, json!({})),
        ("POST /decisions", 200, approved()),
    ]);
    cli.layered();
    let clock = Instant::now();
    cli.pg(WRITE);
    assert_eq!(cli.stage(), "staged");
    cli.pg(TEND);
    assert_eq!(cli.stage(), "staged");
    cli.clear_pause();
    cli.pg(TEND);
    assert_eq!(cli.stage(), "applied");
    cli.pg(TEND);
    assert_eq!(std::fs::read_to_string(cli.project().join("project.md")).unwrap().matches(NOTE).count(), 1);
    let n: i64 = cli.state().query_row("SELECT COUNT(*) FROM events WHERE action='auto'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
    let used: String =
        cli.state().query_row("SELECT value FROM meta WHERE key LIKE 'decide:tokens:%'", [], |r| r.get(0)).unwrap();
    assert_eq!(used, "40");
    let bodies = server.join().unwrap();
    assert_eq!(bodies[1]["model"], "test-worker");
    assert_eq!(bodies[2]["model"], "test-reviewer");
    assert_eq!(bodies[2], bodies[3]);
    let status = cli.pg(&["-p", "demo", "setup", "--autonomy", "status"]);
    let meter: Vec<_> = status.lines().filter(|line| line.contains("reported input tokens")).collect();
    assert!(
        meter.iter().any(|line| line.contains("worker test-worker: 1 reply, 17 reported input tokens")),
        "{status}"
    );
    assert!(
        meter.iter().any(|line| line.contains("reviewer test-reviewer: 1 reply, 23 reported input tokens")),
        "{status}"
    );
    assert!(meter.iter().all(|line| !line.contains(NOTE)), "{status}");
    eprintln!(
        "write, paused tend, resumed tend, idle tend in {:?}: 1 worker + 2 reviewer requests, 1 applied action",
        clock.elapsed()
    );
}

#[test]
fn changed_inbox_or_revoked_permission_prevents_reviewer_retry() {
    for revoke in [true, false] {
        let (cli, server) = serve(vec![
            ("POST /decisions", 200, probe()),
            ("POST /decisions", 200, work()),
            ("POST /decisions", 503, json!({})),
        ]);
        cli.layered();
        cli.pg(WRITE);
        assert_eq!(cli.stage(), "staged");
        assert_eq!(server.join().unwrap().len(), 3);
        if revoke {
            cli.pg(&["setup", "--allow", "none"]);
        } else {
            let inbox = std::fs::read_dir(cli.project().join("inbox")).unwrap().next().unwrap().unwrap().path();
            std::fs::write(inbox, "User's edited note.").unwrap();
        }
        cli.clear_pause();
        cli.pg(TEND);
        assert_eq!(cli.stage(), "moot");
        assert!(!cli.project().join("project.md").exists());
        assert_eq!(std::fs::read_dir(cli.project().join("inbox")).unwrap().count(), 1);
    }
}

#[test]
fn token_cap_stops_review_without_losing_the_proposal() {
    let (cli, server) = serve(vec![
        ("POST /decisions", 200, probe()),
        ("POST /decisions", 200, work()),
        ("POST /decisions", 200, approved()),
    ]);
    cli.layered();
    cli.pg(&["setup", "--token-cap", "17"]);
    cli.pg(WRITE);
    assert_eq!(cli.stage(), "staged");
    assert!(!cli.project().join("project.md").exists());
    // Emulate the next day. Only the reviewer should run now.
    cli.state().execute("DELETE FROM meta WHERE key LIKE 'decide:tokens:%'", []).unwrap();
    cli.pg(TEND);
    assert_eq!(cli.stage(), "applied");
    let calls = server.join().unwrap();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[2]["model"], "test-reviewer");
}

#[test]
fn uncertain_reviewer_keeps_the_action_as_an_open_question() {
    let (cli, server) = serve(vec![
        ("POST /decisions", 200, probe()),
        ("POST /decisions", 200, work()),
        ("POST /decisions", 200, json!({"answers":{"a1":{"noul":0.5},"m1":{"noul":0.5}}})),
    ]);
    cli.layered();
    cli.pg(WRITE);
    cli.pg(TEND);
    assert_eq!(cli.stage(), "asked");
    assert_eq!(server.join().unwrap().len(), 3);
    let n: i64 =
        cli.state().query_row("SELECT COUNT(*) FROM decide_asks WHERE status='open'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
    assert!(!cli.project().join("project.md").exists());
}

#[test]
fn a_failed_journal_is_reported_as_rolled_back_not_applied_or_undone() {
    let (cli, server) = serve(vec![
        ("POST /decisions", 200, probe()),
        ("POST /decisions", 200, work()),
        ("POST /decisions", 200, approved()),
    ]);
    cli.layered();
    cli.pg(&["-p", "demo", "setup", "--autonomy", "status"]);
    cli.state()
        .execute_batch(
            "CREATE TRIGGER fail_auto BEFORE INSERT ON events WHEN NEW.action = 'auto'
            BEGIN SELECT RAISE(FAIL,'journal unavailable'); END;",
        )
        .unwrap();
    cli.pg(WRITE);
    assert_eq!(cli.stage(), "rolled_back");
    assert_eq!(server.join().unwrap().len(), 3);
    let msg = cli.pg(&["-p", "demo", "setup", "--autonomy", "status"]);
    assert!(msg.contains("rolled back:"), "{msg}");
    assert_eq!(std::fs::read_dir(cli.project().join("inbox")).unwrap().count(), 1);
}

#[test]
fn discovery_is_cached_for_work_and_a_throttle_does_not_trigger_fallback() {
    let (cli, server) = serve(vec![
        ("GET /models", 200, json!({"models":[{"name":"models/gemini-decision-2"}]})),
        ("POST /decisions", 200, probe()),
        ("POST /decisions", 200, work()),
        ("GET /models", 429, json!({"error":KEY})),
    ]);
    std::fs::create_dir_all(cli.project().join(".pg")).unwrap();
    cli.pg(&["setup", "--autonomy-key", "-", "--autonomy", "dry", "--allow", "writes", "--job-off", "tidy,scan"]);
    cli.pg(WRITE);
    assert_eq!(cli.stage(), "dry");
    let msg = cli.pg(&["setup", "--model", "auto"]);
    assert!(msg.contains("HTTP 429"), "{msg}");
    let bodies = server.join().unwrap();
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[1]["model"], "gemini-decision-2");
    assert!(!cli.project().join("project.md").exists());
}

#[test]
fn changed_permissions_during_local_catalogue_do_not_send_a_work_request() {
    let models = json!({"models":[{"name":"models/gemini-decision-2"}]});
    let (finish, done) = mpsc::channel();
    let (cli, server) = serve_observed(
        vec![("GET /models", 200, models.clone()), ("POST /decisions", 200, probe()), ("GET /models", 200, models)],
        |i, root| {
            if i == 2 {
                revoke_writes(root);
            }
        },
        Some(done),
    );
    std::fs::create_dir_all(cli.project().join(".pg")).unwrap();
    cli.pg(&["setup", "--autonomy-key", "-", "--autonomy", "on", "--allow", "writes", "--job-off", "tidy,scan"]);
    std::fs::remove_file(cli.tmp.path().join(".decision-gemini.json")).unwrap();
    cli.pg(WRITE);
    finish.send(()).unwrap();
    let calls = server.join().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["input"], "ok");
    assert!(!cli.project().join("project.md").exists());
    let n: i64 = cli.state().query_row("SELECT COUNT(*) FROM events WHERE action='auto'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);
}

#[test]
fn changed_permissions_or_account_while_a_review_runs_do_not_apply_its_reply() {
    for switch_account in [false, true] {
        let (finish, done) = mpsc::channel();
        let (cli, server) = serve_observed(
            vec![
                ("POST /decisions", 200, probe()),
                ("POST /decisions", 200, work()),
                ("POST /decisions", 200, approved()),
            ],
            move |i, root| {
                if i == 2 {
                    if switch_account {
                        std::fs::write(root.join("paragma.env"), "GEMINI_API_KEY=fixture-other-account\n").unwrap();
                    } else {
                        revoke_writes(root);
                    }
                }
            },
            Some(done),
        );
        cli.layered();
        cli.pg(WRITE);
        assert_eq!(cli.stage(), "staged");
        cli.pg(TEND);
        assert_eq!(cli.stage(), "moot");
        finish.send(()).unwrap();
        assert_eq!(server.join().unwrap().len(), 3);
        assert!(!cli.project().join("project.md").exists());
        let n: i64 =
            cli.state().query_row("SELECT COUNT(*) FROM events WHERE action='auto'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
    }
}

#[test]
fn refreshed_models_receive_neutral_verification_before_project_input() {
    for cap in [false, true] {
        let first = json!({"models":[{"name":"models/gemini-decision-1"}]});
        let refreshed = json!({"models":[{"name":"models/gemini-decision-2"},{"name":"models/gemini-decision-3"}]});
        let neutral = json!({"answers":{"t":{"noul":0.99}},"usage":{"input_tokens":3}});
        let mut steps = vec![
            ("GET /models", 200, first),
            ("POST /decisions", 200, probe()),
            ("GET /models", 200, refreshed),
            ("POST /decisions", 403, json!({})),
            ("POST /decisions", 200, neutral),
        ];
        if !cap {
            steps.push(("POST /decisions", 200, work()));
        }
        let (finish, done) = mpsc::channel();
        let (cli, server) = serve_observed(steps, |_, _| {}, Some(done));
        std::fs::create_dir_all(cli.project().join(".pg")).unwrap();
        cli.pg(&["setup", "--autonomy-key", "-", "--autonomy", "dry", "--allow", "writes", "--job-off", "tidy,scan"]);
        std::fs::remove_file(cli.tmp.path().join(".decision-gemini.json")).unwrap();
        if cap {
            cli.pg(&["setup", "--token-cap", "3"]);
        }
        cli.pg(WRITE);
        finish.send(()).unwrap();
        let calls = server.join().unwrap();
        assert_eq!(calls[1]["model"], "gemini-decision-3");
        assert_eq!(calls[2]["model"], "gemini-decision-2");
        assert!(calls[..3].iter().all(|body| body["input"] == "ok"));
        if cap {
            assert_eq!(calls.len(), 3);
        } else {
            assert_eq!(calls[3]["model"], "gemini-decision-2");
            assert!(calls[3]["input"].as_str().unwrap().contains(NOTE));
            assert_eq!(cli.stage(), "dry");
        }
        let status = cli.pg(&["-p", "demo", "setup", "--autonomy", "status"]);
        assert!(status.contains("verification gemini-decision-2: 1 reply, 3 reported input tokens"), "{status}");
        assert!(!cli.project().join("project.md").exists());
    }
}

#[test]
fn code_only_commit_history_is_local_without_combining_project_notes() {
    let (finish, done) = mpsc::channel();
    let (cli, server) = serve_observed(vec![("POST /decisions", 200, probe())], |_, _| {}, Some(done));
    let work = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let mut git = Command::new("git");
        git.env_clear();
        for key in ["PATH", "SystemRoot", "WINDIR", "PATHEXT", "COMSPEC"] {
            if let Some(value) = std::env::var_os(key) {
                git.env(key, value);
            }
        }
        let out = git
            .env("HOME", cli.tmp.path())
            .env("GIT_CONFIG_GLOBAL", cli.tmp.path().join("fixture-git-config"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(work.path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    git(&["init", "-q"]);
    std::fs::write(work.path().join("harbor-guide.txt"), "Ordinary sample documentation.\n").unwrap();
    git(&["add", "harbor-guide.txt"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.org",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "Update harbor guide",
    ]);
    cli.pg(&["open", "demo", "--step", "Update harbor guide"]);
    cli.pg(&["-p", "demo", "link", work.path().to_str().unwrap()]);
    let plan = cli.project().join("project.md");
    let previous = std::fs::read(&plan).unwrap();
    cli.pg(&[
        "setup",
        "--autonomy-key",
        "-",
        "--model",
        "fixture-decision",
        "--autonomy",
        "on",
        "--allow",
        "code",
        "--commits-file",
        "on",
        "--job-off",
        "tidy,scan",
    ]);
    cli.pg(TEND);
    finish.send(()).unwrap();
    assert_eq!(server.join().unwrap().len(), 1);
    assert_eq!(std::fs::read(&plan).unwrap(), previous);
    let log = std::fs::read_to_string(cli.project().join("changes.log")).unwrap();
    assert!(log.contains("Update harbor guide") && !log.contains(" -> "), "{log}");
}
