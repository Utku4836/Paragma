//! Exercise the public CLI with a private memory, an actual Git checkout
//! and fresh reports. No network, user settings or installed test runner.
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

struct Checkout(TempDir);

impl Checkout {
    fn new() -> Self {
        let c = Checkout(tempfile::tempdir().unwrap());
        for dir in ["code", "home", "tmp"] {
            fs::create_dir(c.0.path().join(dir)).unwrap();
        }
        c.git(&["init", "-q", "-b", "feature/refund"]);
        c.write(".gitignore", "cases.xml\nresult.xml\n");
        c.write("before.rs", "pub fn refund() -> u32 { 1 }\n");
        c.write("total.rs", "pub fn total(\n    n: i32,\n) -> i32 { n }\npub fn amount() -> u32 { 0 }\n");
        c.git(&["add", "."]);
        c.git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "base",
        ]);
        c.pg(
            "a",
            &[
                "open",
                "shop",
                "--step",
                "[branch:other] one",
                "--step",
                "two",
                "--step",
                "three [branch:feature/refund]",
            ],
            true,
        );
        c
    }

    fn child(&self, program: &str) -> Command {
        let home = self.0.path().join("home");
        let tmp = self.0.path().join("tmp");
        let mut cmd = Command::new(program);
        // pg run executes a shell; do not pass its fixtures real provider
        // keys, Git credentials, or operating-system profile settings.
        cmd.env_clear();
        for key in ["PATH", "SystemRoot", "WINDIR", "ComSpec", "PATHEXT"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        cmd.env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("XDG_CONFIG_HOME", &home)
            .env("GIT_CONFIG_GLOBAL", home.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("TMPDIR", &tmp)
            .env("TEMP", &tmp)
            .env("TMP", &tmp)
            .current_dir(self.0.path().join("code"));
        cmd
    }

    fn git(&self, args: &[&str]) {
        let out = self.child("git").args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn write(&self, file: &str, text: &str) {
        fs::write(self.0.path().join("code").join(file), text).unwrap();
    }

    fn pg(&self, session: &str, args: &[&str], ok: bool) -> String {
        self.pg_at(&self.0.path().join("code"), session, args, ok)
    }

    fn pg_at(&self, cwd: &Path, session: &str, args: &[&str], ok: bool) -> String {
        let out = self
            .child(env!("CARGO_BIN_EXE_pg"))
            .env("PARAGMA_HOME", self.0.path().join("memory"))
            .env("PARAGMA_SESSION", session)
            .env("PARAGMA_NO_USAGE", "1")
            .env("PARAGMA_NO_SYNC", "1")
            .env("PARAGMA_SLEEP", "off")
            .env("PARAGMA_LOOK", "off")
            .env("PARAGMA_AUTONOMY", "off")
            .env("PG_DEPTH_FIXTURE", "non-secret-test-marker")
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.success(), ok, "{args:?}: {text} {err}");
        if ok || args.contains(&"--json") { text } else { format!("{text} {err}") }
    }

    fn report(&self, session: &str, xml: &str, ok: bool) -> Value {
        self.write("cases.xml", xml);
        self.run_report(session, "", ok)
    }

    fn run_report(&self, session: &str, append: &str, ok: bool) -> Value {
        let copy = if cfg!(windows) { "type cases.xml > result.xml" } else { "cat cases.xml > result.xml" };
        let cmd = format!("{copy}{append}");
        let out = self.pg(session, &["run", "--json", "--report", "result.xml", "--", &cmd], ok);
        serde_json::from_str(&out).unwrap()
    }
}

const PASS: &str = r#"<testsuite><testcase name="works"/></testsuite>"#;
const FAIL: &str = r#"<testsuite><testcase name="works"><failure message="broken"/></testcase></testsuite>"#;

#[test]
fn report_and_finish_checks_follow_the_conversation_and_snapshot() {
    let c = Checkout::new();
    let list = c.pg("a", &["steps", "--branch"], true);
    assert!(list.contains("2. two") && list.contains("3. three") && !list.contains("1. [branch:other]"), "{list}");
    let list = c.pg("a", &["steps", "--branch", "other"], true);
    assert!(list.contains("1. [branch:other]") && !list.contains("3. three"), "{list}");
    let check = ["finish", "done", "--done", "2,3", "--check"];
    assert!(c.pg("a", &check, false).contains("no test result"));
    // The command returns 0. A failing XML report still stops the check.
    let failed = c.report("a", FAIL, false);
    assert_eq!(failed["exit"], 1);
    assert_eq!(failed["new"][0], "works");
    assert_eq!(c.report("b", PASS, true)["tests"]["passed"], 1);
    assert!(c.pg("a", &check, false).contains("did not show passing tests"));
    let stale = c.pg("b", &["run", "--json", "--report", "result.xml", "--", "echo unchanged"], false);
    assert!(stale.contains("report was not updated"), "{stale}");
    c.write("before.rs", "pub fn refund() -> u32 {  2 }\n");
    c.report("a", PASS, true);
    let wrong = ["finish", "wrong branch", "--done", "2,1", "--check"];
    assert!(c.pg("a", &wrong, false).contains("different branch"));
    let wrong = ["finish", "typo", "--done", "2,999", "--check"];
    assert!(c.pg("a", &wrong, false).contains("every open step"));
    assert!(c.pg("a", &["steps"], true).contains("3 open"));
    // Same length and same normalized symbol hash; not the exact code tested.
    c.write("before.rs", "pub fn refund() -> u32 { 2  }\n");
    assert!(c.pg("a", &check, false).contains("code changed"));
    c.write("before.rs", "pub fn refund() -> u32 {  2 }\n");
    assert!(c.pg("a", &check, true).contains("2 steps closed"));
    assert!(c.pg("a", &check, false).contains("no test result"));
    assert!(c.pg("a", &["steps"], true).contains("1 open"));
}

#[test]
fn changed_finds_moves_multiline_signatures_body_only_and_past_failures() {
    let c = Checkout::new();
    c.git(&["mv", "before.rs", "after.rs"]);
    c.write("total.rs", "pub fn total(\n    n: i64,\n) -> i32 { n as i32 }\npub fn amount() -> u32 { 1 }\n");
    c.report("a", FAIL, false);
    let text = c.pg("a", &["ls", "--changed"], true);
    assert!(text.contains("refund") && text.contains("moved to after.rs:1"), "{text}");
    assert!(text.contains("signature changed") && text.contains("n: i64"), "{text}");
    assert!(text.contains("1 inside only") && text.contains("amount"), "{text}");
    assert!(text.contains("tests that broke before with these files: works"), "{text}");
}

#[test]
fn sarif_errors_fail_the_check_but_are_not_tests_or_fixes() {
    let c = Checkout::new();
    let sarif =
        r#"{"version":"2.1.0","runs":[{"results":[{"level":"error","ruleId":"E1","message":{"text":"bad"}}]}]}"#;
    let active = c.report("a", sarif, false);
    assert_eq!(active["errors"][0], "unknown:1: E1: bad");
    assert_eq!(active["tests"]["failed"], 0);
    let clean = c.report("a", r#"{"version":"2.1.0","runs":[{"results":[]}]}"#, true);
    assert_eq!(clean["tests"]["passed"], 0);
    assert!(c.pg("a", &["finish", "no tests", "--done", "2", "--check"], false).contains("did not show passing tests"));
}

#[test]
fn a_successful_command_cannot_certify_code_changed_while_it_ran() {
    let c = Checkout::new();
    c.write("cases.xml", PASS);
    let result = c.run_report("a", " && echo // edit-during-test >> before.rs", true);
    assert_eq!(result["exit"], 0);
    assert_eq!(result["tests"]["passed"], 1);
    assert!(result["said"].to_string().contains("checkout changed during the command"));
    let check = ["finish", "verified", "--done", "2", "--check"];
    assert!(c.pg("a", &check, false).contains("no verified Git snapshot"));
    assert!(c.pg("a", &["steps"], true).contains("3 open"));
    c.run_report("a", "", true);
    // Same commit and files, different branch: not the checkout tested.
    c.git(&["switch", "-qc", "different"]);
    assert!(c.pg("a", &check, false).contains("code changed"));
    c.git(&["switch", "-q", "feature/refund"]);
    assert!(c.pg("a", &check, true).contains("1 step closed"));
}

#[test]
fn a_snapshot_after_the_command_does_not_rescue_missing_preflight_evidence() {
    let c = Checkout::new();
    c.git(&["switch", "--orphan", "empty"]);
    c.write("cases.xml", PASS);
    let result = c.run_report("a", " && git switch -q feature/refund", true);
    assert_eq!(result["tests"]["passed"], 1);
    let check = ["finish", "verified", "--done", "2", "--check"];
    assert!(c.pg("a", &check, false).contains("no verified Git snapshot"));
    assert!(c.pg("a", &["steps"], true).contains("3 open"));
}

#[test]
fn the_test_shell_gets_only_fixture_environment() {
    let c = Checkout::new();
    let command = if cfg!(windows) {
        "if defined OPENAI_API_KEY (exit /b 91) else if defined PG_DEPTH_HOST_ONLY (exit /b 92) else (echo %PG_DEPTH_FIXTURE%)"
    } else {
        "test -z \"${OPENAI_API_KEY+x}${PG_DEPTH_HOST_ONLY+x}\" && echo \"$PG_DEPTH_FIXTURE\""
    };
    let result = c.pg("a", &["run", "--json", "--", command], true);
    assert!(result.contains("non-secret-test-marker"));
}

#[test]
fn an_after_only_fingerprint_cannot_authorize_a_checked_handoff() {
    let c = Checkout::new();
    c.report("a", PASS, true);
    // Simulate what a post-tool observation records: the exact same
    // checkout fingerprint, but without before-and-after provenance.
    let db = rusqlite::Connection::open(c.0.path().join("memory/projects/shop/.pg/state.db")).unwrap();
    assert_eq!(db.execute("UPDATE runs SET code = substr(code, length('checkout-v3:') + 1)", []).unwrap(), 1);
    let check = ["finish", "verified", "--done", "2", "--check"];
    assert!(c.pg("a", &check, false).contains("no verified Git snapshot"));
}

#[test]
fn project_selection_cannot_certify_a_different_checkout_even_of_the_same_commit() {
    let c = Checkout::new();
    let other = c.0.path().join("unrelated");
    let cloned = c
        .child("git")
        .args(["clone", "--quiet", "--no-local"])
        .arg(c.0.path().join("code"))
        .arg(&other)
        .output()
        .unwrap();
    assert!(cloned.status.success(), "{}", String::from_utf8_lossy(&cloned.stderr));
    fs::write(other.join("cases.xml"), PASS).unwrap();
    let copy = if cfg!(windows) { "type cases.xml > result.xml" } else { "cat cases.xml > result.xml" };
    let args = ["-p", "shop", "run", "--json", "--report", "result.xml", "--", copy];
    let said = c.pg_at(&other, "a", &args, true);
    let result: Value = serde_json::from_str(&said).unwrap();
    assert_eq!(result["tests"]["passed"], 1);
    let handoff = ["-p", "shop", "finish", "verified", "--done", "3", "--check"];
    assert!(c.pg("a", &handoff, false).contains("no verified Git snapshot"));

    let subdir = c.0.path().join("code/sub");
    fs::create_dir(&subdir).unwrap();
    fs::write(subdir.join("cases.xml"), PASS).unwrap();
    let result: Value = serde_json::from_str(&c.pg_at(&subdir, "a", &args, true)).unwrap();
    assert_eq!(result["tests"]["passed"], 1);
    assert!(c.pg_at(&other, "a", &handoff, false).contains("no verified Git snapshot"));
    assert!(c.pg("a", &handoff, true).contains("1 step closed"));
}
