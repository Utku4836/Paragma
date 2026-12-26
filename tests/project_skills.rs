//! Exercise real hook and CLI entry points on synthetic project memory.
//! No agent credentials or model requests are needed by these fixtures.

#![allow(clippy::disallowed_methods, reason = "tests make their own throwaway files")]

use serde_json::{Value, json};
use std::{
    fs,
    io::Write as _,
    path::PathBuf,
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;

const SKILL: &str = "invoice-skills/billing/refund-window";
const ERROR: &str = "error: refund window policy mismatch";
const REPAIR: &str = "# Refund window policy mismatch\n\nChange window.txt to approved. Rerun the original check.\n";
/// Never said: that there is no skill is no news about an error.
const NEED: &str = "no matching project skill";

struct Fixture(TempDir);

impl Fixture {
    fn unlinked() -> Self {
        let me = Self(tempfile::tempdir().unwrap());
        for dir in ["invoice", "other", "profile", "tmp"] {
            fs::create_dir(me.0.path().join(dir)).unwrap();
        }
        me
    }

    fn new() -> Self {
        let me = Self::unlinked();
        for project in ["invoice", "other"] {
            me.pg(project, "setup", &["open", project], true);
            fs::write(me.0.path().join(project).join("window.txt"), "outdated\n").unwrap();
            #[cfg(windows)]
            {
                let dir = me.0.path().join(project);
                // Compare bytes rather than relying on findstr's line-ending rules.
                fs::write(dir.join("approved-window.txt"), b"approved\n").unwrap();
                fs::write(
                    dir.join("check-window.cmd"),
                    concat!(
                        "@echo off\r\n",
                        "fc.exe /b window.txt approved-window.txt >nul\r\n",
                        "if errorlevel 1 (\r\n",
                        "  echo error: refund window policy mismatch 1>&2\r\n",
                        "  exit /b 1\r\n",
                        ")\r\n",
                        "echo checkout passed\r\n",
                        "exit /b 0\r\n"
                    ),
                )
                .unwrap();
            }
        }
        me
    }

    fn home(&self) -> PathBuf {
        self.0.path().join("memory")
    }

    fn cli(&self, project: &str, session: &str) -> Command {
        let profile = self.0.path().join("profile");
        let tmp = self.0.path().join("tmp");
        let mut c = Command::new(env!("CARGO_BIN_EXE_pg"));
        c.env_clear();
        for key in ["PATH", "SystemRoot", "WINDIR", "ComSpec", "PATHEXT"] {
            if let Some(val) = std::env::var_os(key) {
                c.env(key, val);
            }
        }
        c.env("HOME", &profile)
            .env("USERPROFILE", &profile)
            .env("XDG_CONFIG_HOME", &profile)
            .env("PARAGMA_HOME", self.home())
            .env("PARAGMA_SESSION", session)
            .env("GIT_CONFIG_GLOBAL", profile.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("TMPDIR", &tmp)
            .env("TEMP", &tmp)
            .env("TMP", &tmp)
            .env("PARAGMA_NO_USAGE", "1")
            .env("PARAGMA_NO_SYNC", "1")
            .env("PARAGMA_SLEEP", "off")
            .env("PARAGMA_VECTORS", "now")
            .env("PARAGMA_PATIENCE_MS", "20000")
            .env("PARAGMA_AUTONOMY", "off")
            .current_dir(self.0.path().join(project));
        c
    }

    fn pg(&self, project: &str, session: &str, args: &[&str], pass: bool) -> String {
        let out = self.cli(project, session).args(args).output().unwrap();
        check(out, pass)
    }

    fn add_skill(&self) {
        self.pg("invoice", "setup", &["write", SKILL, REPAIR], true);
    }

    fn hook(&self, project: &str, agent: &str, session: &str, error: &str) -> String {
        self.hook_response(project, agent, session, "test refund window", json!({"exit_code": 1, "stderr": error}))
    }

    fn hook_response(&self, project: &str, agent: &str, session: &str, command: &str, response: Value) -> String {
        let input = json!({
            "hook_event_name":"PostToolUse",
            "session_id": session,
            "turn_id": "fixture-turn",
            "tool_use_id": "fixture-tool",
            "cwd": self.0.path().join(project),
            "tool_name": "Bash",
            "tool_input": {"command": command},
            "tool_response": response,
        });
        self.raw_hook(project, agent, &input.to_string())
    }

    fn raw_hook(&self, project: &str, agent: &str, frame: &str) -> String {
        let mut child = self
            .cli(project, "ignored")
            .env("PARAGMA_HOOK_DEBUG", "1")
            .args(["hook", agent])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let write = child.stdin.take().unwrap().write_all(frame.as_bytes());
        assert!(write.is_ok() || write.is_err_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe));
        let result = child.wait_with_output().unwrap();
        assert!(result.stderr.is_empty(), "{}", String::from_utf8_lossy(&result.stderr));
        check(result, true)
    }

    fn run(&self, project: &str, session: &str, pass: bool) -> String {
        self.pg(project, session, &["run", "--", command()], pass)
    }
}

fn check(out: Output, pass: bool) -> String {
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.success(), pass, "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    text
}

fn command() -> &'static str {
    if cfg!(windows) {
        "call check-window.cmd"
    } else {
        "if grep -qx approved window.txt; then echo checkout passed; else echo 'error: refund window policy mismatch' >&2; exit 1; fi"
    }
}

#[test]
fn a_quiet_hook_does_not_consume_the_explicit_run_suggestion() {
    let f = Fixture::new();
    f.add_skill();
    for agent in ["claude", "codex"] {
        assert!(f.hook("invoice", agent, "same", ERROR).is_empty());
        let session = format!("{agent}:same");
        assert!(f.run("invoice", &session, false).contains(SKILL));
        assert!(f.hook("invoice", agent, "same", ERROR).is_empty());
        assert!(!f.run("invoice", &session, false).contains("project skill:"));
    }
}

#[test]
fn reads_the_named_skill_and_reruns_the_original_check_after_repair() {
    let f = Fixture::new();
    f.add_skill();
    let before = f.run("invoice", "repair", false);
    assert!(before.contains(SKILL), "{before}");
    let window = f.0.path().join("invoice/window.txt");
    assert_eq!(fs::read_to_string(&window).unwrap(), "outdated\n");
    let advice = f.pg("invoice", "repair", &["read", SKILL], true);
    assert!(advice.contains("Change window.txt to approved."), "{advice}");
    // Simulate an agent choosing to apply this bounded, synthetic procedure.
    // pg must not have edited the file merely by suggesting or opening it.
    assert_eq!(fs::read_to_string(&window).unwrap(), "outdated\n");
    fs::write(window, "approved\n").unwrap();
    assert!(f.run("invoice", "repair", true).contains("checkout passed"));
}

#[test]
fn neither_another_project_nor_an_unrelated_error_gets_a_skill() {
    let f = Fixture::new();
    f.add_skill();
    let text = f.hook("other", "claude", "outside", ERROR);
    assert!(text.is_empty(), "{text}");
    let text = f.hook("invoice", "codex", "unrelated", "error: viewport frame geometry invalid");
    assert!(text.is_empty(), "{text}");
}

#[test]
fn a_new_revision_is_visible_even_if_the_failure_is_unchanged() {
    let f = Fixture::new();
    assert!(!f.run("invoice", "a", false).contains(NEED));
    f.add_skill();
    assert!(f.run("invoice", "a", false).contains(SKILL));
    assert!(!f.run("invoice", "a", false).contains(SKILL));
    let body = format!("{REPAIR}Check that you are in the billing workspace.\n");
    f.pg("invoice", "setup", &["write", SKILL, &body], true);
    assert!(f.run("invoice", "a", false).contains(SKILL));
}

#[test]
fn a_budget_omission_does_not_consume_the_hint() {
    let f = Fixture::new();
    f.add_skill();
    let thin = f.pg("invoice", "tiny", &["--budget", "1", "run", "--", command()], false);
    assert!(!thin.contains(SKILL));
    assert!(f.run("invoice", "tiny", false).contains(SKILL));
}

#[test]
fn setup_replaces_old_guidance_without_repeating_or_removing_user_text() {
    let f = Fixture::new();
    let place = f.0.path().join("invoice/AGENTS.md");
    fs::write(&place, concat!(
        "# Prototype\n\n<!-- paragma:start -->\n## Memory (Paragma)\n\n",
        "- Always, before your final answer on real work: `pg finish \"<what was done; what is next>\" --done <step numbers>`.\n",
        "Keep the original fixtures.\n<!-- paragma:end -->\n"
    )).unwrap();
    f.pg("invoice", "setup", &["setup", "codex", "--dir", "."], true);
    let config = fs::read_to_string(&place).unwrap();
    assert!(config.contains("On an error: a matching project skill first"), "{config}");
    assert!(config.contains("Keep the original fixtures.") && !config.contains("Always, before your final answer"));
    f.pg("invoice", "setup", &["setup", "codex", "--dir", "."], true);
    assert_eq!(fs::read_to_string(&place).unwrap(), config);
    f.pg("invoice", "setup", &["skill", "repair"], false);
}

#[test]
fn simultaneous_native_replays_leave_one_run_and_no_false_skill_delivery() {
    let f = Fixture::new();
    f.add_skill();
    let (a, b) = std::thread::scope(|threads| {
        let a = threads.spawn(|| f.hook("invoice", "codex", "parallel", ERROR));
        let b = threads.spawn(|| f.hook("invoice", "codex", "parallel", ERROR));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert!(a.is_empty() && b.is_empty(), "{a} | {b}");
    let db = rusqlite::Connection::open(f.home().join("projects/invoice/.pg/state.db")).unwrap();
    let count = |sql| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT count(*) FROM events WHERE action='run'"), 1);
    assert_eq!(count("SELECT count(*) FROM runs"), 1);
    assert_eq!(count("SELECT count(*) FROM events WHERE action IN ('skill-suggested','skill-advisory','finish')"), 0);
    assert_eq!(count("SELECT count(*) FROM hook_receipts"), 1);
    let before = (
        count("SELECT count(*) FROM events"),
        count("SELECT count(*) FROM shown"),
        count("SELECT count(*) FROM sessions"),
    );
    for _ in 0..2 {
        let diagnostics = f.pg("invoice", "inspector", &["doctor", "--hooks"], true);
        assert!(
            diagnostics.contains("Codex: last local PostToolUse") && diagnostics.contains("1/1024"),
            "{diagnostics}"
        );
        assert!(!diagnostics.contains(ERROR) && !diagnostics.contains(SKILL));
    }
    assert_eq!(
        before,
        (
            count("SELECT count(*) FROM events"),
            count("SELECT count(*) FROM shown"),
            count("SELECT count(*) FROM sessions")
        )
    );
}

#[test]
fn setup_replaces_its_own_handlers_and_preserves_unrelated_ones() {
    let f = Fixture::new();
    for (agent, file) in [("codex", ".codex/hooks.json"), ("claude", ".claude/settings.local.json")] {
        let path = f.0.path().join("invoice").join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let third = json!({"type":"command","command":format!("report-local-usage pg hook {agent}")});
        let group = json!({"hooks":[third.clone()]});
        let old = json!({"type":"command","command":format!("pg hook {agent}")});
        fs::write(
            &path,
            json!({"owner":"preserve","hooks":{
                "UserPromptSubmit":[{"hooks":[old.clone(),third.clone()]}],
                "PreToolUse":[{"hooks":[old]}]
            }})
            .to_string(),
        )
        .unwrap();
        f.pg("invoice", "setup", &["setup", agent, "--dir", ".", "--hooks"], true);
        let installed: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        // the other handler as it was, then one of Paragma's own in place of the old one
        let prompt = installed["hooks"]["UserPromptSubmit"].as_array().unwrap();
        assert!(prompt.len() == 2 && prompt[0] == group, "{prompt:?}");
        assert_eq!(installed["hooks"]["PreToolUse"].as_array().unwrap().len(), 1);
        assert!(installed["hooks"]["PreCompact"].is_null());
        assert_eq!(installed["hooks"]["SessionStart"][0]["matcher"], "startup|resume|clear|compact");
        assert!(installed["hooks"]["PostToolUse"].is_array());
        assert!(!installed.to_string().contains("statusMessage"));
        f.pg("invoice", "setup", &["setup", agent, "--dir", ".", "--no-hooks"], true);
        let removed: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(removed, json!({"owner":"preserve","hooks":{"UserPromptSubmit":[group]}}));
    }
}

#[test]
fn busy_local_state_skips_the_observation_without_blocking_or_consuming_its_receipt() {
    use std::sync::mpsc::{channel, sync_channel};
    use std::time::{Duration, Instant};
    let f = Fixture::new();
    let path = f.home().join("projects/invoice/.pg/state.db");
    let (locked_tx, locked_rx) = sync_channel(0);
    let (done_tx, done_rx) = channel();
    let lock = std::thread::spawn(move || {
        let db = rusqlite::Connection::open(path).unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        locked_tx.send(()).unwrap();
        let _ = done_rx.recv_timeout(Duration::from_secs(8));
        db.execute_batch("ROLLBACK").unwrap();
    });
    locked_rx.recv().unwrap();
    let t = Instant::now();
    assert!(f.hook("invoice", "claude", "busy", ERROR).is_empty());
    let elapsed = t.elapsed();
    let _ = done_tx.send(());
    lock.join().unwrap();
    assert!(elapsed < Duration::from_secs(4), "passive hook waited {elapsed:?}");
    let read = rusqlite::Connection::open(f.home().join("projects/invoice/.pg/state.db")).unwrap();
    let n = || read.query_row("SELECT COUNT(*) FROM runs", [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(n(), 0);
    assert!(f.hook("invoice", "claude", "busy", ERROR).is_empty());
    assert_eq!(n(), 1);
}

#[test]
fn retired_skills_are_not_recommended_as_current() {
    let f = Fixture::new();
    f.add_skill();
    let path = f.home().join("projects/invoice").join(format!("{SKILL}.md"));
    fs::write(path, format!("---\nstatus: superseded\n---\n{REPAIR}")).unwrap();
    assert!(f.hook("invoice", "claude", "old", ERROR).is_empty());
    let text = f.run("invoice", "claude:old", false);
    assert!(!text.contains(NEED) && !text.contains(SKILL), "{text}");
}

#[test]
fn new_and_linked_project_instructions_match_the_real_open_paths() {
    let f = Fixture::unlinked();
    let guide = f.pg("invoice", "guide", &["skill", "--core"], true);
    assert!(guide.contains("pg open <name> --goal") && guide.contains("already linked"), "{guide}");
    f.pg("invoice", "first", &["open"], false);
    let start = f.pg(
        "invoice",
        "first",
        &[
            "open",
            "invoice",
            "--goal",
            "Review billing",
            "--step",
            "Verify the checks",
            "--decision",
            "Keep approval manual",
        ],
        true,
    );
    assert!(start.contains("Review billing") && start.contains("Verify the checks"), "{start}");
    let next = f.pg("invoice", "second", &["open"], true);
    assert!(next.contains("Review billing") && next.contains("Verify the checks"), "{next}");
    let decision = f.pg("invoice", "second", &["find", "Keep approval manual"], true);
    assert!(decision.contains("Keep approval manual"), "{decision}");
}

#[test]
fn an_ambiguous_worktree_does_not_pick_a_project_by_recent_activity() {
    let f = Fixture::new();
    let cwd = f.0.path().join("invoice");
    f.pg("other", "link-setup", &["link", cwd.to_str().unwrap()], true);
    let open = json!({"hook_event_name":"SessionStart","session_id":"shared","cwd":cwd});
    assert!(!f.raw_hook("invoice", "claude", &open.to_string()).contains("belongs to project"));
    assert!(f.hook("invoice", "codex", "shared", ERROR).is_empty());
    for project in ["invoice", "other"] {
        let db = rusqlite::Connection::open(f.home().join("projects").join(project).join(".pg/state.db")).unwrap();
        assert_eq!(db.query_row("SELECT COUNT(*) FROM runs", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }
}

#[test]
fn native_hooks_do_not_guess_when_link_identity_lookup_exceeds_its_budget() {
    let f = Fixture::new();
    let file = f.home().join("projects/.links");
    let mut rows: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    for i in 0..257 {
        rows[f.0.path().join(format!("fixture-link-{i}")).to_str().unwrap()] = json!([{"project":"other","used":1}]);
    }
    fs::write(file, rows.to_string()).unwrap();
    let open = json!({"hook_event_name":"SessionStart","session_id":"over-budget","cwd":f.0.path().join("invoice")});
    assert!(!f.raw_hook("invoice", "codex", &open.to_string()).contains("belongs to project"));
    let explicit = f.pg("invoice", "explicit", &["-p", "invoice", "open"], true);
    assert!(explicit.contains("invoice"));
}

#[cfg(unix)]
#[test]
fn aliases_of_the_same_worktree_are_resolved_before_observing_or_giving_context() {
    let f = Fixture::new();
    let a = f.0.path().join("native-spelling");
    let b = f.0.path().join("other-link-spelling");
    for alias in [&a, &b] {
        std::os::unix::fs::symlink(f.0.path().join("invoice"), alias).unwrap();
    }
    let start = |session| json!({"hook_event_name":"SessionStart","session_id":session,"cwd":a});
    let native = |agent, v: Value| f.raw_hook("invoice", agent, &v.to_string());
    let opened: Value = serde_json::from_str(&native("claude", start("first"))).unwrap();
    assert!(opened["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("invoice"));
    f.pg("invoice", "same-link", &["link", a.to_str().unwrap()], true);
    let opened: Value = serde_json::from_str(&native("codex", start("again"))).unwrap();
    assert!(opened["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("invoice"));
    let run = |session| {
        json!({"hook_event_name":"PostToolUse","session_id":session,"cwd":a,
        "tool_use_id":"check","tool_name":"Bash","tool_input":{"command":"test refund window"},
        "tool_response":{"exit_code":1,"stderr":ERROR}})
    };
    assert!(native("codex", run("check")).is_empty());
    let count = |name| {
        let db = rusqlite::Connection::open(f.home().join("projects").join(name).join(".pg/state.db")).unwrap();
        db.query_row("SELECT COUNT(*) FROM runs", [], |r| r.get::<_, i64>(0)).unwrap()
    };
    assert_eq!(count("invoice"), 1);
    f.pg("other", "separate-link", &["link", b.to_str().unwrap()], true);
    assert!(!native("claude", start("ambiguous")).contains("belongs to project"));
    assert!(native("codex", run("ambiguous")).is_empty());
    assert_eq!(count("invoice"), 1);
    assert_eq!(count("other"), 0);
}

#[test]
fn a_statusless_diagnostic_neither_speaks_nor_invents_a_run() {
    let f = Fixture::new();
    f.add_skill();
    let text = f.hook_response("invoice", "codex", "advice", "./check", json!(format!("{ERROR}\n")));
    assert!(text.is_empty(), "{text}");
    assert!(f.hook_response("invoice", "codex", "advice", "./check", json!(ERROR)).is_empty());
    for (session, output) in [
        ("body", json!({"stdout":format!("Exit code 1\n{ERROR}")})),
        ("example", json!({"stdout":format!("example:\n{{\"exit_code\":1}}\n{ERROR}")})),
        ("summary", json!({"stdout":"test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured"})),
    ] {
        assert!(f.hook_response("invoice", "codex", session, "./check", output).is_empty());
    }
    f.pg("invoice", "codex:advice", &["read", SKILL], true);

    let db = rusqlite::Connection::open(f.home().join("projects/invoice/.pg/state.db")).unwrap();
    let n: u32 = db.query_row("SELECT COUNT(*) FROM runs", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0, "advisory must not invent a run or a test outcome");
    let n: u32 = db
        .query_row("SELECT COUNT(*) FROM events WHERE action IN ('run','fixed','fix-shown','auto')", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

#[test]
fn tools_with_examples_near_matches_other_projects_and_success_stay_quiet() {
    let f = Fixture::new();
    f.add_skill();
    for (case, command, response) in [
        ("file", "cat policy.md", json!(ERROR)),
        ("print", "echo error: refund window policy mismatch", json!(ERROR)),
        ("flag", "cargo test --help", json!(ERROR)),
        ("pipeline", "cargo test | cat", json!(ERROR)),
        ("quoted", "./check", json!(format!("{ERROR:?}"))),
        ("fenced", "./check", json!(format!("output example:\n{ERROR}\n"))),
        ("indented", "./check", json!(format!("  {ERROR}"))),
        ("near", "./check", json!("error: refund window policy statement")),
        ("known-success", "./check", json!({"exit_code": 0, "stdout": ERROR})),
        ("success-header", "./check", json!(format!("Process exited with code 0\n{ERROR}"))),
    ] {
        let text = f.hook_response("invoice", "codex", case, command, response);
        assert!(text.is_empty(), "{case}: {text}");
    }
    assert!(f.hook_response("invoice", "claude", "statusless", "./check", json!(ERROR)).is_empty());
    assert!(f.hook_response("other", "codex", "outside", "./check", json!(ERROR)).is_empty());
}

#[test]
fn hooks_answer_valid_events_only_and_never_record_payloads() {
    let f = Fixture::new();
    let cwd = f.0.path().join("invoice");
    const PRIVATE: &str = "private-fixture-no-raw-hook-content";
    let db = rusqlite::Connection::open(f.home().join("projects/invoice/.pg/state.db")).unwrap();
    for agent in ["claude", "codex"] {
        let session = format!("{agent}:edit-session");
        db.execute(
            "INSERT INTO events(at,conversation,action,target,detail) VALUES(1,?1,'after-edit','window.txt','n1* n2')",
            [&session],
        )
        .unwrap();
        let raw = |value: Value| f.raw_hook("invoice", agent, &value.to_string());
        assert!(f.raw_hook("invoice", agent, "not valid json").is_empty());
        assert!(raw(json!({"hook_event_name":"SessionStart","cwd":cwd})).is_empty());
        let from = |source: &str| {
            raw(json!({"hook_event_name":"SessionStart","cwd":cwd,"session_id":"quiet","source":source}))
        };
        assert!(from("other").is_empty());
        assert!(from("compact").contains("invoice") && from("clear").contains("invoice"));
        let mut start = json!({"hook_event_name":"SessionStart","cwd":cwd,"session_id":"quiet","event_id":"start"});
        let response: Value = serde_json::from_str(&raw(start.clone())).unwrap();
        assert_eq!(response.as_object().unwrap().len(), 1);
        let context = &response["hookSpecificOutput"];
        assert_eq!(context["hookEventName"], "SessionStart");
        assert!(context["additionalContext"].as_str().unwrap().contains("invoice"));
        assert!(raw(start.clone()).is_empty(), "duplicate launch");
        start["session_id"] = json!("bad\nidentifier");
        assert!(raw(start).is_empty());
        let outside = raw(json!({"hook_event_name":"SessionStart","cwd":f.0.path(),"prompt":PRIVATE}));
        assert!(!outside.contains(PRIVATE) && !outside.contains("belongs to project"));
        for kind in ["UserPromptSubmit", "Stop", "PreToolUse", "PostToolUseFailure", "PreCompact", "unknown-event"] {
            assert!(
                raw(json!({"hook_event_name":kind,"session_id":"quiet","cwd":cwd,"prompt":PRIVATE,
                "tool_name":"Edit","tool_input":{"file_path":"window.txt","old_string":PRIVATE}}))
                .is_empty()
            );
        }
        assert!(raw(json!({"hook_event_name":"SessionStart","cwd":cwd,"padding":PRIVATE.repeat(12000)})).is_empty());
        let event = json!({"hook_event_name":"PostToolUse","session_id":"edit-session","tool_use_id":"edit1",
            "cwd":cwd,"tool_name":"Edit","tool_input":{"file_path":"window.txt","old_string":PRIVATE}});
        // the second conversation hears that the first is at the same file
        let said = raw(event.clone());
        assert!(!said.contains(PRIVATE), "{said}");
        assert_eq!(said.contains("is changing window.txt too"), agent == "codex", "{said}");
        assert!(raw(event).is_empty(), "the same delivery again");
    }
    let count = |sql| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT count(*) FROM events WHERE action='edit' AND target='window.txt'"), 2);
    assert_eq!(count("SELECT count(*) FROM events WHERE action='finish'"), 0);
    assert_eq!(count("SELECT count(*) FROM events WHERE action='after-edit' AND detail='n1* n2'"), 2);
    assert_eq!(count("SELECT count(*) FROM events WHERE action='after-edit-shown'"), 0);
    assert!(!fs::read_to_string(f.home().join("hook.log")).unwrap().contains(PRIVATE));
    drop(db);
    for name in ["state.db", "state.db-wal"] {
        let kept = fs::read(f.home().join("projects/invoice/.pg").join(name)).unwrap_or_default();
        assert!(!kept.windows(PRIVATE.len()).any(|w| w == PRIVATE.as_bytes()), "a message is not kept: {name}");
    }
}

#[test]
fn skills_are_copied_where_the_agents_look_and_follow_the_ones_in_memory() {
    let f = Fixture::new();
    let code = f.0.path().join("invoice");
    // the agents of this computer
    for dir in [".claude", ".codex"] {
        fs::create_dir_all(f.0.path().join("profile").join(dir)).unwrap();
    }
    let git = |args: &[&str]| {
        String::from_utf8(Command::new("git").args(args).current_dir(&code).output().unwrap().stdout).unwrap()
    };
    git(&["init", "-q"]);
    let theirs = code.join(".claude/skills/mine/SKILL.md");
    fs::create_dir_all(theirs.parent().unwrap()).unwrap();
    fs::write(&theirs, "---\nname: mine\ndescription: my own\n---\nKeep.\n").unwrap();
    git(&["add", ".claude"]);

    let skill = "When: an invoice is sent again.\nNot when: it is a new one.\n\nSteps:\n1. Void the old one.";
    f.pg("invoice", "a", &["write", "invoice-skills/billing/yeniden gönder", skill], true);
    let copies =
        [".claude/skills", ".agents/skills"].map(|p| code.join(p).join("invoice-billing-yeniden-gonder/SKILL.md"));
    for copy in &copies {
        let text = fs::read_to_string(copy).unwrap();
        assert!(text.starts_with("---\nname: invoice-billing-yeniden-gonder\ndescription: \"Use when an invoice is sent again. Not when it is a new one.\"\n---\n"), "{text}");
        assert!(text.contains("1. Void the old one."));
    }
    assert!(!git(&["status", "--short"]).contains("invoice-billing"), "{}", git(&["status", "--short"]));
    // changed in memory: changed there; a skill of the user's stays as it is
    f.pg(
        "invoice",
        "a",
        &["write", "invoice-skills/billing/yeniden gönder", "--append", "2. Tell the customer."],
        true,
    );
    assert!(copies.iter().all(|c| fs::read_to_string(c).unwrap().contains("2. Tell the customer.")));
    // taken out: gone there too
    f.pg("invoice", "a", &["rm", "invoice-skills/billing/yeniden gönder"], true);
    assert!(copies.iter().all(|c| !c.exists()));
    assert!(fs::read_to_string(&theirs).unwrap().ends_with("Keep.\n"));
    // a key in a skill does not reach the code folder; the setting turns copies off
    f.pg("invoice", "a", &["write", "invoice-skills/ok", "When: always.\nDo it."], true);
    assert!(code.join(".claude/skills/invoice-ok/SKILL.md").is_file());
    fs::write(f.home().join("config.toml"), "[memory]\nskills = \"off\"\n").unwrap();
    f.pg("invoice", "a", &["open"], true);
    assert!(!code.join(".claude/skills/invoice-ok").exists());
}

#[test]
fn a_correction_made_in_a_copy_is_taken_into_its_skill() {
    let f = Fixture::new();
    let code = f.0.path().join("invoice");
    for dir in [".claude", ".codex"] {
        fs::create_dir_all(f.0.path().join("profile").join(dir)).unwrap();
    }
    let skill = "invoice-skills/send";
    f.pg("invoice", "a", &["write", skill, "When: an invoice is sent again.\n\n1. Void the old one."], true);
    let copy = code.join(".claude/skills/invoice-send/SKILL.md");
    let other = code.join(".agents/skills/invoice-send/SKILL.md");
    let edit = |file: &PathBuf, from: &str, to: &str| {
        let t = fs::read_to_string(file).unwrap();
        assert!(t.contains(from), "{t}");
        fs::write(file, t.replacen(from, to, 1)).unwrap();
    };
    let open = |session: &str| f.pg("invoice", session, &["open"], true);
    let read = || f.pg("invoice", "a", &["read", skill], true);

    // only the copy changed: taken, said once, and both copies follow
    edit(&copy, "1. Void the old one.", "1. Void the old one, then tell the customer.");
    let brief = open("b");
    assert!(brief.contains("was corrected in its copy") && brief.contains("pg undo"), "{brief}");
    assert!(read().contains("then tell the customer"), "{}", read());
    assert!(fs::read_to_string(&other).unwrap().contains("then tell the customer"));
    assert!(!open("c").contains("corrected"));
    // and can be taken back
    f.pg("invoice", "a", &["undo"], true);
    assert!(!read().contains("then tell the customer"), "{}", read());
    assert!(!fs::read_to_string(&copy).unwrap().contains("then tell the customer"));

    // the description an agent sharpened
    edit(
        &other,
        "description: \"Use when an invoice is sent again.\"",
        "description: Use when a customer lost an invoice.",
    );
    assert!(open("d").contains("was corrected in its copy"));
    assert!(read().contains("Use when a customer lost an invoice."), "{}", read());
    assert!(fs::read_to_string(&copy).unwrap().contains("Use when a customer lost an invoice."));

    // both changed: neither is touched, said while it lasts
    edit(&copy, "1. Void the old one.", "1. Call the customer.");
    // (changed in memory without a command here, as a sync does)
    let note = f.home().join("projects/invoice/invoice-skills/send.md");
    let changed = fs::read_to_string(&note).unwrap() + "2. Keep the number.\n";
    fs::write(&note, changed).unwrap();
    for session in ["e", "f"] {
        let brief = open(session);
        assert!(brief.contains("not taken into it") && brief.contains("SKILL.md"), "{brief}");
    }
    assert!(read().contains("Keep the number") && !read().contains("Call the customer"), "{}", read());
    let kept = fs::read_to_string(&copy).unwrap();
    assert!(kept.contains("Call the customer") && !kept.contains("Keep the number"), "{kept}");
    assert!(fs::read_to_string(&other).unwrap().contains("Keep the number"));
    // the skill goes: the changed copy stays
    f.pg("invoice", "a", &["rm", skill], true);
    assert!(copy.exists() && !other.exists());
    assert!(open("g").contains("which has none now"));
    fs::remove_file(&copy).unwrap();
    assert!(!open("h").contains("which has none now"));

    // a copy an earlier pg wrote carries no fingerprint
    f.pg("invoice", "a", &["write", skill, "When: an invoice is sent again.\n\n1. Void the old one."], true);
    let t = fs::read_to_string(&copy).unwrap();
    let at = t.find(".md #").unwrap() + 3;
    fs::write(&copy, format!("{}{}", &t[..at], &t[at + 18..]).replace("1. Void", "1. Cancel")).unwrap();
    assert!(open("i").contains("was corrected in its copy"));
    assert!(read().contains("1. Cancel the old one."), "{}", read());
}

#[test]
fn a_message_names_the_skill_for_it_and_a_skill_that_is_out_of_date_says_so() {
    let f = Fixture::new();
    let code = f.0.path().join("invoice");
    fs::create_dir_all(code.join("tools")).unwrap();
    fs::write(code.join("tools/send.sh"), "").unwrap();
    f.pg("invoice", "a", &["write", "invoice-skills/release/publish", "When: a new version is released to customers.\n\n1. Run `sh tools/send.sh vX.Y.Z`.\n2. Read `docs/none.md`."], true);
    let ask = |session: &str, text: &str| {
        let event = json!({"hook_event_name":"UserPromptSubmit","session_id":session,"cwd":code,"prompt":text});
        f.raw_hook("invoice", "claude", &event.to_string())
    };
    let said = ask("s1", "let's release the new version to our customers");
    assert!(said.contains("(skill publish)") && said.contains("Open it before you start"), "{said}");
    assert!(ask("s2", "what a lovely morning").is_empty());
    assert!(!f.pg("invoice", "a", &["skill"], true).contains("out of date"));
    fs::remove_file(code.join("tools/send.sh")).unwrap();
    let list = f.pg("invoice", "a", &["skill"], true);
    assert!(list.contains("out of date: it names tools/send.sh") && !list.contains("docs/none.md"), "{list}");
}

#[test]
fn work_done_for_the_third_time_is_worth_a_skill() {
    let f = Fixture::new();
    let done = |session: &str, text: &str| f.pg("invoice", session, &["finish", text], true);
    assert!(!done("a", "Released version 1.1 to npm; next: docs").contains("no skill"));
    assert!(!done("b", "Fixed the rounding of totals; next: tests").contains("no skill"));
    assert!(!done("c", "Released version 1.2 to npm; next: a pause").contains("no skill"));
    let third = done("d", "Released version 1.3 to npm; next: the site");
    assert!(third.contains("done 2 times before and has no skill"), "{third}");
    f.pg(
        "invoice",
        "d",
        &["write", "invoice-skills/release/npm", "When: a version is released to npm.\n1. Tag it."],
        true,
    );
    let fourth = done("e", "Released version 1.4 to npm; next: rest");
    assert!(fourth.contains("its skill is invoice-skills/release/npm"), "{fourth}");
}

#[test]
fn a_skill_is_written_without_a_question_for_repeated_steps_and_rules() {
    let f = Fixture::new();
    let pg = |args: &[&str]| f.pg("invoice", "steps", args, true);
    for v in ["1.1", "1.2", "1.3"] {
        pg(&["open", "--step", &format!("Release version {v} to npm")]);
    }
    pg(&["open", "--step", "Fix the rounding of totals"]);
    let list = pg(&["steps"]);
    let number = |text: &str| {
        let line = list.lines().find(|l| l.contains(text)).unwrap();
        line.split("] ").nth(1).unwrap().split('.').next().unwrap().to_string()
    };
    let done = |text: &str| pg(&["steps", "--done", &number(text)]);
    assert!(!done("version 1.1").contains("no skill"));
    assert!(!done("rounding").contains("no skill"));
    assert!(!done("version 1.2").contains("no skill"));
    let third = done("version 1.3");
    assert!(third.contains("done 2 times before and has no skill") && third.contains("without asking"), "{third}");
    // several rules on one piece of work
    assert!(!pg(&["write", "--rule", "Release notes are written before a version is released."]).contains("one skill"));
    assert!(!pg(&["write", "--rule", "A version is released only from the main branch."]).contains("one skill"));
    assert!(!pg(&["write", "--rule", "Amounts are kept in cents."]).contains("one skill"));
    pg(&["write", "--rule", "After a version is released, check it on npm."]);
    let last = pg(&["write", "--rule", "Release a version only when the tests pass on every system."]);
    assert!(last.contains("write that as one skill in invoice-skills/") && !last.contains("r3"), "{last}");
    // nothing asks first any more
    for text in [&third, &last, &pg(&["skill", "--core"])] {
        assert!(!text.contains("ask the user whether") && !text.contains("ask the owner before"), "{text}");
    }
}
