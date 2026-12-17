//! Exercise real hook and CLI entry points on synthetic project memory.
//! No agent credentials or model requests are needed by these fixtures.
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
const NEED: &str = "no matching project skill for this error";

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
            .env("PARAGMA_LOOK", "off")
            .env("PARAGMA_SLEEP", "off")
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
        let mut child = self
            .cli(project, "ignored")
            .args(["hook", agent])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.to_string().as_bytes()).unwrap();
        let out = check(child.wait_with_output().unwrap(), true);
        if out.trim().is_empty() {
            return out;
        }
        let result: Value = serde_json::from_str(&out).unwrap();
        result["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_string()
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
fn hook_and_run_share_a_single_project_skill_delivery() {
    let f = Fixture::new();
    f.add_skill();
    let text = f.hook("invoice", "claude", "same", ERROR);
    assert_eq!(text.matches(SKILL).count(), 1, "{text}");
    assert!(!f.run("invoice", "claude:same", false).contains("project skill:"), "{text}");
    let text = f.run("invoice", "codex:same", false);
    assert!(text.contains(SKILL), "{text}");
    assert!(!f.hook("invoice", "codex", "same", ERROR).contains("project skill:"));
    let text = f.hook("invoice", "codex", "different", ERROR);
    assert!(text.contains(SKILL), "{text}");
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
    assert!(text.contains(NEED) && !text.contains(SKILL), "{text}");
    let text = f.hook("invoice", "codex", "unrelated", "error: viewport frame geometry invalid");
    assert!(text.contains(NEED) && !text.contains(SKILL), "{text}");
}

#[test]
fn a_new_revision_is_visible_even_if_the_failure_is_unchanged() {
    let f = Fixture::new();
    assert!(f.run("invoice", "a", false).contains(NEED));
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
    assert!(config.contains("On an error, open a matching project skill"), "{config}");
    assert!(config.contains("Keep the original fixtures.") && !config.contains("Always, before your final answer"));
    f.pg("invoice", "setup", &["setup", "codex", "--dir", "."], true);
    assert_eq!(fs::read_to_string(&place).unwrap(), config);
    assert!(f.pg("invoice", "setup", &["skill", "repair"], true).contains("Rerun the original check"));
}

#[test]
fn simultaneous_hook_calls_do_not_repeat_the_same_skill_revision() {
    let f = Fixture::new();
    f.add_skill();
    let (a, b) = std::thread::scope(|threads| {
        let a = threads.spawn(|| f.hook("invoice", "codex", "parallel", ERROR));
        let b = threads.spawn(|| f.hook("invoice", "codex", "parallel", ERROR));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_eq!(a.matches(SKILL).count() + b.matches(SKILL).count(), 1, "{a} | {b}");
}

#[test]
fn retired_skills_are_not_recommended_as_current() {
    let f = Fixture::new();
    f.add_skill();
    let path = f.home().join("projects/invoice").join(format!("{SKILL}.md"));
    fs::write(path, format!("---\nstatus: superseded\n---\n{REPAIR}")).unwrap();
    let text = f.hook("invoice", "claude", "old", ERROR);
    assert!(text.contains(NEED) && !text.contains(SKILL), "{text}");
}

#[test]
fn new_and_linked_project_instructions_match_the_real_open_paths() {
    let f = Fixture::unlinked();
    let guide = f.pg("invoice", "guide", &["skill"], true);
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
fn codex_statusless_bash_reports_only_an_exact_local_skill_as_advice() {
    let f = Fixture::new();
    f.add_skill();
    let text = f.hook_response("invoice", "codex", "advice", "./check", json!(format!("{ERROR}\n")));
    assert!(text.contains(SKILL), "{text}");
    assert!(text.contains("did not report an exit status") && text.contains("If this diagnostic was a real failure"));
    assert!(f.hook_response("invoice", "codex", "advice", "./check", json!(ERROR)).is_empty());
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
fn statusless_advice_rejects_examples_near_matches_other_projects_and_success() {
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
        assert!(!text.contains(SKILL), "{case}: {text}");
    }
    assert!(f.hook_response("invoice", "claude", "statusless", "./check", json!(ERROR)).is_empty());
    assert!(f.hook_response("other", "codex", "outside", "./check", json!(ERROR)).is_empty());
}
