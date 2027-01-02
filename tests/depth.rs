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
            .env("PARAGMA_VECTORS", "now")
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

#[test]
fn recall_evidence_keeps_rank_support_separate_from_source_status_and_scope() {
    let c = Checkout::new();
    let project = c.0.path().join("memory/projects/shop");
    fs::create_dir_all(project.join("decisions")).unwrap();
    for (path, id, date, status, amount) in [
        ("pilot-a.md", "d1", "2026-04-10", "active", "14"),
        ("pilot-b.md", "d2", "2026-04-11", "active", "30"),
        ("pilot-old.md", "d3", "2026-03-08", "active", "90"),
        ("pilot-draft.md", "d4", "2026-04-12", "draft", "45"),
    ] {
        let replaced = if id == "d3" { "superseded_by: d2\n" } else { "" };
        fs::write(project.join("decisions").join(path), format!(
            "---\nid: {id}\ntype: decision\ntitle: Harbor pilot archive policy\ndate: {date}\nstatus: {status}\n{replaced}---\n# Harbor pilot archive policy\n\n## Decision\nRetain the harbor pilot archive for {amount} days.\n",
        )).unwrap();
    }
    let text = c.pg("evidence", &["find", "harbor pilot archive policy", "--why", "--budget", "4000"], true);
    assert!(text.contains("d1 evidence: shop · 2026-04-10 · active"), "{text}");
    assert!(text.contains("d2 evidence: shop · 2026-04-11 · active"), "{text}");
    assert!(text.contains("d4 evidence: shop · 2026-04-12 · draft") && !text.contains("90 days"), "{text}");
    let conflicts: Vec<_> = text.lines().filter(|line| line.contains("possible conflict:")).collect();
    assert_eq!(conflicts.len(), 1, "{text}");
    assert!(conflicts[0].contains("d1") && conflicts[0].contains("d2") && !conflicts[0].contains("d4"), "{text}");
    let machine =
        c.pg("mcp-evidence", &["find", "harbor pilot archive policy", "--mcp-result", "--budget", "4000"], true);
    let body: Value = serde_json::from_str(&machine).unwrap();
    let rows = body["matches"].as_array().unwrap();
    let note = rows.iter().find(|r| r["id"] == "d2").unwrap();
    assert_eq!(note["project"], "shop");
    assert_eq!(note["evidence"]["record_date"], "2026-04-11");
    assert_eq!(note["evidence"]["status"], "active");
    assert!(note["evidence"]["rank_support"].is_string());
    assert!(rows.iter().all(|r| r["id"] != "d3"));
    assert_eq!(rows.iter().find(|r| r["id"] == "d4").unwrap()["evidence"]["status"], "draft");
    let old = c.pg("history", &["read", "d3"], true);
    assert!(old.contains("90 days") && old.contains("not in force"), "{old}");
}

#[test]
fn recall_finds_existing_english_and_turkish_notes_in_both_directions() {
    let c = Checkout::new();
    c.pg("seed", &["write", "reference/payment", "Refunds return the deposit to the same voucher holder."], true);
    c.pg("seed", &["write", "reference/cache", "Önbellek yeniden kurulur. Süre dolunca dosyalar kaldırılır."], true);
    let english = c.pg("english", &["find", "cache expiration", "--why"], true);
    assert!(english.contains("reference/cache") && english.contains("Önbellek"), "{english}");
    let turkish = c.pg("turkish", &["find", "İADE", "--why"], true);
    assert!(turkish.contains("reference/payment") && turkish.contains("same voucher"), "{turkish}");
    assert!(turkish.lines().any(|line| line.contains("evidence:") && line.contains("· unmarked ·")), "{turkish}");
}

#[test]
fn a_title_in_the_questions_words_does_not_hide_the_note_in_another_language() {
    let c = Checkout::new();
    let project = c.0.path().join("memory/projects/shop");
    c.pg("seed", &["write", "reference/schedule", "Yedekleme gece yapılır. Bildirim sabah gönderilir."], true);
    let draft = project.join("literal.md");
    for (session, state) in
        [("draft", "status: draft"), ("replaced", "superseded_by: d2"), ("current", "status: active")]
    {
        fs::write(
            &draft,
            format!(
                "---\nid: d1\ntype: decision\ntitle: Backup notification\n{state}\n---\n\
                 ## Decision\nThe lantern desk accepts boxes in the morning.\n"
            ),
        )
        .unwrap();
        let out = c.pg(session, &["find", "backup notification", "--why", "--budget", "4000"], true);
        assert!(out.contains("reference/schedule"), "{out}");
    }
}

#[test]
fn a_note_written_a_moment_ago_is_found_beside_the_ones_read_already() {
    let c = Checkout::new();
    c.pg("a", &["open", "--goal", "Smoke test"], true);
    c.pg("a", &["find", "smoke"], true); // the goal is read for meaning
    let later = |args: &[&str]| {
        // as while the background run has not come to it
        let out = c
            .child(env!("CARGO_BIN_EXE_pg"))
            .args(args)
            .env("PARAGMA_HOME", c.0.path().join("memory"))
            .env("PARAGMA_SESSION", "a")
            .env("PARAGMA_NO_SYNC", "1")
            .env("PARAGMA_VECTORS", "off")
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    later(&["write", "--rule", "Smoke tests run in CI on every platform."]);
    let found = later(&["find", "smoke test platform"]);
    assert!(found.contains("Smoke tests run in CI"), "{found}");
}

#[test]
fn split_decision_conflicts_use_the_statement_not_the_matched_rationale() {
    let c = Checkout::new();
    let project = c.0.path().join("memory/projects/shop");
    // Make the decision statement and rationale distinct index chunks.
    let padding = "Supporting notes by the harbor committee for its project record. ".repeat(27);
    for same_statement in [true, false] {
        for (id, days, visits) in [("d1", 14, 6), ("d2", if same_statement { 14 } else { 30 }, 8)] {
            fs::write(
                project.join(format!("{id}.md")),
                format!(
                    "---\nid: {id}\ntype: decision\ntitle: Harbor pilot archive policy\nstatus: active\n---\n\
                     ## Decision\nRetain the records for {days} days.\n\n\
                     ## Rationale\nThe lighthouse beacon commissioning register has {visits} visits.\n\n\
                     ## Background\n{padding}\n"
                ),
            )
            .unwrap();
        }
        let out = c.pg(
            if same_statement { "shared" } else { "different" },
            &["find", "lighthouse beacon commissioning register visits", "--why", "--budget", "4000"],
            true,
        );
        assert!(out.contains("Rationale"), "{out}");
        let conflicts: Vec<_> = out.lines().filter(|line| line.contains("possible conflict:")).collect();
        if same_statement {
            assert!(conflicts.is_empty(), "{out}");
        } else {
            assert_eq!(conflicts.len(), 1, "{out}");
            assert!(conflicts[0].contains("d1") && conflicts[0].contains("d2"), "{out}");
        }
    }
}

#[test]
fn a_compacted_conversation_preserves_activity_without_writing_a_handoff() {
    use std::io::Write as _;
    use std::process::Stdio;
    let c = Checkout::new();
    c.pg("claude:native-fixture", &["write", "reference/notes", "Prepared a local test fixture."], true);
    let plan = c.0.path().join("memory/projects/shop/project.md");
    let before = fs::read(&plan).unwrap();
    let event = serde_json::json!({
        "hook_event_name":"PreCompact", "session_id":"native-fixture", "cwd":c.0.path().join("code")
    });
    let mut native = c
        .child(env!("CARGO_BIN_EXE_pg"))
        .env("PARAGMA_HOME", c.0.path().join("memory"))
        .env("PARAGMA_AUTONOMY", "off")
        .env("PARAGMA_NO_SYNC", "1")
        .args(["hook", "claude"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(native.stdin.take().unwrap(), "{event}").unwrap();
    let result = native.wait_with_output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(fs::read(&plan).unwrap(), before);
    let ready = c.pg("claude:native-fixture", &["open"], true);
    assert!(ready.contains("two"));
    let chosen = c.pg("claude:native-fixture", &["finish", "Fixture prepared; confirm the regular build next"], true);
    assert!(chosen.contains("handoff saved"));
    assert!(fs::read_to_string(&plan).unwrap().contains("Fixture prepared"));
    let saved = fs::read(&plan).unwrap();
    let after = c.pg("another-conversation", &["open"], true);
    assert!(after.contains("Fixture prepared"), "{after}");
    assert_eq!(fs::read(&plan).unwrap(), saved);
}

#[test]
fn explicit_source_preview_neither_executes_the_attachment_nor_initializes_memory() {
    let root = tempfile::tempdir().unwrap();
    let c = Checkout(root);
    for dir in ["code", "home", "tmp"] {
        fs::create_dir(c.0.path().join(dir)).unwrap();
    }
    c.write("sample.sh", "#!/bin/sh\necho hello > ran.txt\n");
    let gone = c.pg("preview", &["--order", "local:1", "read", "--attachment", "sample.sh"], false);
    assert!(gone.contains("--order is gone: put commands that depend on each other in one pg batch"), "{gone}");
    assert!(!c.0.path().join("memory").exists());
    let out = c.pg("preview", &["read", "--attachment", "sample.sh#2"], true);
    assert!(out.contains("source text") && out.contains("echo hello > ran.txt"), "{out}");
    assert!(!out.contains("#!/bin/sh"), "{out}");
    assert!(!c.0.path().join("code/ran.txt").exists());
    assert!(!c.0.path().join("memory").exists());
}

#[test]
fn linked_attachment_preview_keeps_note_and_working_directory_choices() {
    let c = Checkout::new();
    c.write("working.rs", "fn local_source() {}\n");
    fs::write(c.0.path().join("memory/projects/shop/notes.toml"), "title = \"Shelf notes\"\n").unwrap();
    let from_work = c.pg("preview", &["read", "--attachment", "working.rs"], true);
    let from_notes = c.pg("preview", &["read", "--attachment", "notes.toml"], true);
    assert!(from_work.contains("fn local_source()"), "{from_work}");
    assert!(from_notes.contains("Shelf notes"), "{from_notes}");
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

#[test]
fn project_focus_changes_with_local_work_and_recorded_blockers() {
    let c = Checkout::new();
    assert!(c.pg("fresh", &["open"], true).contains("Focus · returning to this project"));
    c.pg("fresh", &["steps", "--take", "2"], true);
    let active = c.pg("fresh", &["open"], true);
    assert!(
        active.contains("Focus · active work in this conversation") && active.contains("Working on: 2. two"),
        "{active}"
    );
    let command = if cfg!(windows) {
        "echo error: refund window policy mismatch & exit /b 1"
    } else {
        "echo 'error: refund window policy mismatch' >&2; exit 1"
    };
    c.pg("fresh", &["run", "--", command], false);
    let blocked = c.pg("fresh", &["open"], true);
    assert!(blocked.contains("Focus · blocked on a check in this conversation"), "{blocked}");
    assert!(blocked.contains("Latest failing check here: exit 1"), "{blocked}");
    let another = c.pg("other", &["open"], true);
    assert!(!another.contains("Latest failing check here"), "{another}");
    c.pg("fresh", &["write", "--ask", "Which policy window?"], true);
    let waiting = c.pg("fresh", &["open"], true);
    assert!(waiting.contains("Focus · waiting for input") && waiting.contains("Which policy window?"), "{waiting}");
    let first = c.pg("new", &["open", "atlas", "--new", "--goal", "Verify the map"], true);
    assert!(first.contains("Focus · starting a new project"), "{first}");
}

#[test]
fn returning_focus_uses_the_recent_current_decision_without_filling_an_empty_budget() {
    let c = Checkout::new();
    let first = c.pg("writer", &["write", "--decision", "Use the east channel for the pilot route"], true);
    assert!(first.contains("ok d1 (decision created)"), "{first}");
    let early = c.pg("reviewer", &["open"], true);
    assert!(early.contains("Recent recorded decision: d1") && early.contains("east channel"), "{early}");
    c.pg("writer", &["write", "--decision", "Prefer the west channel after the ferry repair"], true);
    let late = c.pg("reviewer", &["open"], true);
    let focus = late.lines().find(|l| l.starts_with("Recent recorded decision:")).unwrap_or_default();
    assert!(focus.contains("west channel") && !focus.contains("east channel"), "{late}");
    let short = c.pg("reviewer", &["--budget", "10", "open"], true);
    assert!(!short.contains("Recent recorded decision:"), "{short}");
}

#[test]
fn skill_use_receipt_links_the_recorded_command_report_to_the_opened_revision() {
    let c = Checkout::new();
    let skill = "shop-skills/billing/refund-window";
    let text = "# Refund window policy mismatch\n\nCheck the billing fixture before rerunning.";
    c.pg("a", &["write", skill, text], true);
    let fails = if cfg!(windows) {
        "echo error: refund window policy mismatch & exit /b 1"
    } else {
        "echo 'error: refund window policy mismatch' >&2; exit 1"
    };
    c.pg("unobserved", &["run", "--", fails], false);
    c.pg("a", &["read", skill], true);
    let failed_attempt = c.pg("b", &["run", "--used-skill", skill, "--", "echo must not run"], false);
    assert!(!failed_attempt.contains("Skill use reported"), "{failed_attempt}");
    let source = c.pg("a", &["read", skill], true);
    assert!(source.contains("Check the billing fixture"), "{source}");
    let unreported = c.pg("a", &["run", "--used-skill", skill, "--", "echo check finished"], true);
    assert!(unreported.contains("Skill use not recorded"));
    let passing = "echo test result: ok. 1 passed; 0 failed; 0 ignored";
    let passing = if cfg!(windows) { passing } else { "echo 'test result: ok. 1 passed; 0 failed; 0 ignored'" };
    let applied = c.pg("a", &["run", "--used-skill", skill, "--", passing], true);
    assert!(
        applied.contains("Skill use reported") && applied.contains("command reported a passing check"),
        "{applied}"
    );
    let db = rusqlite::Connection::open(c.0.path().join("memory/projects/shop/.pg/state.db")).unwrap();
    let linked: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM events report JOIN events run
         ON run.rowid = CAST(substr(report.detail, 66) AS INTEGER)
         AND run.conversation = report.conversation AND run.rowid < report.rowid
         JOIN runs stored ON stored.conversation = run.conversation AND stored.command = run.target
         WHERE report.action = 'skill-use-reported' AND run.action = 'run' AND stored.exit = 0 AND stored.passed = 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(linked, 1);
    let report = c.pg("maint", &["doctor", "--maintenance"], true);
    assert!(
        report.contains(
            "1 suggested, 1 opened, 1 reported uses with command-reported passes, 1 suggestions with no opening observed"
        ),
        "{report}"
    );
    c.pg("setup", &["write", skill, &format!("{text}\n\nUpdated procedure.")], true);
    let stale = c.pg("a", &["run", "--used-skill", skill, "--", passing], false);
    assert!(!stale.contains("Skill use reported"), "{stale}");
}

#[test]
fn setup_lists_local_hook_configuration_without_claiming_client_acceptance() {
    let c = Checkout::new();
    let codex = c.0.path().join("synthetic-codex");
    fs::create_dir(&codex).unwrap();
    let hooks = codex.join("hooks.json");
    let unrelated = serde_json::json!({"fixture": "preserve", "hooks": {"SessionStart": []}});
    fs::write(&hooks, unrelated.to_string()).unwrap();
    fs::write(codex.join("AGENTS.md"), "Owner example: keep terminal text readable.\n").unwrap();
    let pg = |args: &[&str]| {
        let out = c
            .child(env!("CARGO_BIN_EXE_pg"))
            .env("CODEX_HOME", &codex)
            .env("PARAGMA_HOME", c.0.path().join("memory"))
            .env("PARAGMA_NO_SYNC", "1")
            .env("PARAGMA_AUTONOMY", "off")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(pg(&["setup", "--list"]).lines().any(|l| l.contains("Codex") && l.contains("hooks not detected")));
    pg(&["setup", "codex", "--global", "--hooks"]);
    assert!(
        pg(&["setup", "--list"]).lines().any(|l| l.contains("Codex") && l.contains("hooks found; verify in client"))
    );
    assert!(pg(&["setup", "hooks"]).contains("does not prove that the client ran it"));

    // Package names, not the test runner's cargo pg executable. The paths
    // are config text only: neither setup inspection nor removal runs the hooks.
    let frames = serde_json::json!([
        {"type": "command", "command": "C:/fixture/bin/pg-windows-x64.exe hook codex"},
        {"type": "command", "command": r"C:\fixture\bin\pg-windows-arm64.exe hook codex"},
        {"type": "command", "command": "C:/fixture/bin/pg-win32-x64.exe hook codex"}
    ]);
    let other = serde_json::json!({"type": "command", "command": "C:/fixture/bin/pg-windows-helper.exe hook codex"});
    let write_frames = |handlers: Value| {
        let fixture = serde_json::json!({
            "fixture": "preserve",
            "hooks": {"SessionStart": [{"hooks": handlers}]}
        });
        fs::write(&hooks, fixture.to_string()).unwrap();
    };
    let found =
        || pg(&["setup", "--list"]).lines().any(|l| l.contains("Codex") && l.contains("hooks found; verify in client"));
    for handler in frames.as_array().unwrap() {
        write_frames(serde_json::json!([handler]));
        assert!(found(), "{handler}");
    }
    let fixture_with_other = || {
        let mut handlers = frames.as_array().unwrap().clone();
        handlers.push(other.clone());
        serde_json::json!(handlers)
    };
    write_frames(fixture_with_other());
    pg(&["setup", "--update"]);
    let updated = fs::read_to_string(&hooks).unwrap();
    assert!(found() && updated.contains("pg-windows-helper.exe"));
    assert!(!updated.contains("C:/fixture/bin/pg-windows-x64.exe"));
    assert!(!updated.contains("pg-windows-arm64.exe") && !updated.contains("pg-win32-x64.exe"));

    write_frames(fixture_with_other());
    pg(&["setup", "codex", "--global", "--no-hooks"]);
    let doc: Value = serde_json::from_slice(&fs::read(hooks).unwrap()).unwrap();
    assert_eq!(doc["fixture"], unrelated["fixture"]);
    assert_eq!(doc["hooks"]["SessionStart"][0]["hooks"], serde_json::json!([other]));
    let original = fs::read_to_string(codex.join("AGENTS.md")).unwrap();
    assert!(original.contains("Owner example: keep terminal text readable."));
    assert!(pg(&["setup", "--list"]).lines().any(|l| l.contains("Codex") && l.contains("hooks not detected")));
}

#[test]
fn a_short_brief_never_replaces_the_latest_handoff_with_old_instructions() {
    let c = Checkout::new();
    let sibling = c.0.path().join("sibling");
    fs::create_dir(&sibling).unwrap();
    c.pg_at(&sibling, "sibling-start", &["open", "other"], true);
    c.pg_at(&sibling, "sibling-work", &["finish", "SIBLING_VIOLET: keep its boxes."], true);
    for (session, command) in [("a0", "OLD_JADE"), ("a1", "OLD_RED"), ("a2", "OLD_TULIP")] {
        c.pg(session, &["finish", command], true);
    }
    let latest = format!("Güncel: {} KİRAZ — do not deliver the old boxes.", "İzmir deposu incelendi. ".repeat(360));
    c.pg("latest", &["finish", &latest], true);
    let start = |budget| c.pg("reader", &["open", "--budget", budget], true);
    let small = start("300");
    assert!(small.contains("latest handoff omitted: pg read shop:project"), "{small}");
    for old in ["OLD_JADE", "OLD_RED", "OLD_TULIP"] {
        assert!(!small.contains(old), "{small}");
    }
    assert!(!small.contains("Güncel:") && !small.contains("KİRAZ"), "{small}");
    assert!(!start("0").contains("OLD_"));
    let wide = start("7500");
    assert!(wide.contains(&latest) && wide.contains("OLD_RED") && wide.contains("OLD_TULIP"));
    assert!(!wide.contains("OLD_JADE") && !wide.contains("handoff omitted"));
    // The printed target still means the initiating project when followed from a different checkout.
    let selected = c.pg_at(&sibling, "read-source", &["read", "shop:project", "--budget", "7500"], true);
    assert!(selected.contains(&latest) && !selected.contains("SIBLING_VIOLET"), "{selected}");
    c.pg("rename", &["mv", "shop", "Antep's Depo"], true);
    let renamed = start("300");
    assert!(renamed.contains("pg read -- \"Antep's Depo:project\""));
    assert!(!renamed.contains("pg read Antep") && !renamed.contains("OLD_"));
    // The source pointer's default read does not fit; the next displayed
    // command must keep its argument and put global flags before --.
    let default = c.pg_at(&sibling, "quoted", &["read", "--", "Antep's Depo:project"], true);
    assert!(default.contains(r#"pg read --budget 2400 -- "Antep's Depo:project""#));
    assert!(!default.contains("pg read Antep's Depo"));
    let next = c.pg_at(&sibling, "quoted", &["read", "--budget", "2400", "--", "Antep's Depo:project"], true);
    assert!(!next.contains("SIBLING_VIOLET"));
    let exact = c.pg_at(&sibling, "quoted", &["read", "--budget", "7500", "--", "Antep's Depo:project"], true);
    assert!(exact.contains(&latest) && !exact.contains("SIBLING_VIOLET"));
    #[cfg(unix)]
    {
        // Execute the exact printed shell commands, not pre-split target
        // arguments, from the sibling project, until the complete source fits.
        let run_printed = |command: &str| {
            let x = c
                .child("sh")
                .env("PARAGMA_HOME", c.0.path().join("memory"))
                .env("PARAGMA_SESSION", "quoted-printed")
                .env("PARAGMA_NO_USAGE", "1")
                .env("PARAGMA_NO_SYNC", "1")
                .env("PARAGMA_SLEEP", "off")
                .env("PARAGMA_VECTORS", "now")
                .env("PARAGMA_AUTONOMY", "off")
                .env("PG_FIXTURE_EXE", env!("CARGO_BIN_EXE_pg"))
                .current_dir(&sibling)
                .args(["-c", &format!(r#"pg() {{ "$PG_FIXTURE_EXE" "$@"; }}{nl}{command}"#, nl = "\n")])
                .output()
                .unwrap();
            assert!(x.status.success(), "{command}: {}", String::from_utf8_lossy(&x.stderr));
            String::from_utf8(x.stdout).unwrap()
        };
        let mut command = renamed.lines().find_map(|l| l.strip_prefix("latest handoff omitted: ")).unwrap().to_string();
        let mut completed = false;
        for _ in 0..8 {
            let shown = run_printed(&command);
            assert!(!shown.contains("SIBLING_VIOLET"));
            if shown.contains(&latest) {
                completed = true;
                break;
            }
            command = shown
                .lines()
                .filter(|l| l.starts_with("... more below line "))
                .find_map(|l| l.split_once(": ").map(|(_, cmd)| cmd.to_string()))
                .unwrap();
        }
        assert!(completed, "did not reach the complete latest handoff through the printed commands");
    }
    c.pg("rename", &["mv", "Antep's Depo", "Antep & Co"], true);
    let unusual = start("300");
    assert!(unusual.contains("read Handoffs in the selected project's project.md"));
    assert!(!unusual.contains("pg read Antep") && !unusual.contains("OLD_"));
    let direct = c.pg_at(&sibling, "unusual", &["read", "--budget", "300", "--", "Antep & Co:project"], true);
    assert!(direct.contains("repeat this read of the same selected project with --budget 600"));
    assert!(!direct.contains("pg read Antep & Co"));
    let exact = c.pg_at(&sibling, "unusual", &["read", "--budget", "7500", "--", "Antep & Co:project"], true);
    assert!(exact.contains(&latest) && !exact.contains("SIBLING_VIOLET"));
}

#[test]
fn a_brief_reads_recent_handoffs_with_original_heading_and_fence_rules() {
    let c = Checkout::new();
    let note_path = c.0.path().join("memory/projects/shop/project.md");
    let body = fs::read_to_string(&note_path).unwrap();
    // A hand-edited section can contain fenced headings, outer section
    // boundaries, Unicode, and different line endings. Only actual entries
    // determine the three newest; none of the source text is rewritten.
    let additions = "\n## Handoffs\n   ### latest\n  Türkçe START\n```md\n### FENCED\n## NOT_A_SECTION\n```\n  END  \n\n### earlier two\n  IMMUTABLE_TWO\n\n### earlier one\n IMMUTABLE_ONE\n\n### fourth\n HIDDEN_FOURTH\n\n## following\n NOT_A_HANDOFF\n";
    let stored = format!("{body}{additions}").replace('\n', "\r\n");
    fs::write(&note_path, &stored).unwrap();
    let brief = c.pg("observer", &["open", "--budget", "5000"], true);
    assert!(
        brief.contains("last handoff (latest):\nTürkçe START\n```md\n### FENCED\n## NOT_A_SECTION\n```\n  END"),
        "{brief}"
    );
    assert!(
        brief.contains("earlier (earlier two): IMMUTABLE_TWO")
            && brief.contains("earlier (earlier one): IMMUTABLE_ONE"),
        "{brief}"
    );
    assert!(!brief.contains("HIDDEN_FOURTH") && !brief.contains("NOT_A_HANDOFF"), "{brief}");
    let read = c.pg("reader", &["read", "shop:project", "--budget", "5000"], true);
    assert!(read.contains("HIDDEN_FOURTH") && read.contains("NOT_A_HANDOFF"), "{read}");
    assert_eq!(fs::read_to_string(&note_path).unwrap(), stored);
}
