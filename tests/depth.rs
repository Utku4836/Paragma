//! Exercise the public CLI with a private memory, an actual Git checkout
//! and fresh reports. No network, user settings or installed test runner.
use serde_json::Value;
use std::fs;
use std::process::Command;
use tempfile::TempDir;

struct Checkout(TempDir);

impl Checkout {
    fn new() -> Self {
        let c = Checkout(tempfile::tempdir().unwrap());
        fs::create_dir(c.0.path().join("code")).unwrap();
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

    fn git(&self, args: &[&str]) {
        let out = Command::new("git").current_dir(self.0.path().join("code")).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn write(&self, file: &str, text: &str) {
        fs::write(self.0.path().join("code").join(file), text).unwrap();
    }

    fn pg(&self, session: &str, args: &[&str], ok: bool) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_pg"))
            .env("PARAGMA_HOME", self.0.path().join("memory"))
            .env("PARAGMA_SESSION", session)
            .env_remove("PARAGMA_PROJECT")
            .env("PARAGMA_NO_USAGE", "1")
            .env("PARAGMA_NO_SYNC", "1")
            .env("PARAGMA_SLEEP", "off")
            .env("PARAGMA_LOOK", "off")
            .current_dir(self.0.path().join("code"))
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
        let cmd = if cfg!(windows) { "type cases.xml > result.xml" } else { "cat cases.xml > result.xml" };
        let out = self.pg(session, &["run", "--json", "--report", "result.xml", "--", cmd], ok);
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
