//! v0.9 compatibility reference: old serialized observations still mean
//! what they meant. The old per-turn renderers are test-only, never called
//! from a native v1 event. Every record and worktree in this test is fake.
use super::*;
use crate::code::{CodeIndex, notes::CodeNotes};
use crate::decide::store;
use crate::project::skills;
use std::process::Command;

#[test]
fn historical_queue_is_readable_but_a_quiet_observation_cannot_deliver_it() -> Result<()> {
    // Settings and native conversation keys depend on process context. Run
    // in a separate process instead of temporarily changing other tests'
    // environment or looking up a profile from the caller's machine.
    if std::env::var_os("PG_TEST_HOOK_HISTORY_CHILD").is_none() {
        let temp = tempfile::tempdir()?;
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.env_clear();
        for name in ["PATH", "SystemRoot", "WINDIR", "ComSpec", "PATHEXT"] {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        let out = cmd
            .args([
                "--exact",
                "cli::hook::legacy_tests::historical_queue_is_readable_but_a_quiet_observation_cannot_deliver_it",
                "--nocapture",
            ])
            .current_dir(temp.path())
            .env("HOME", temp.path())
            .env("USERPROFILE", temp.path())
            .env("PARAGMA_HOME", temp.path().join("memory"))
            .env("PARAGMA_SESSION", "codex:legacy")
            .env("XDG_CONFIG_HOME", temp.path())
            .env("GIT_CONFIG_GLOBAL", temp.path().join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PARAGMA_AUTONOMY", "dry")
            .env("PARAGMA_NO_USAGE", "1")
            .env("PARAGMA_NO_SYNC", "1")
            .env("PG_TEST_HOOK_HISTORY_CHILD", "1")
            .output()?;
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return Ok(());
    }
    let home = Home::locate();
    let project = home.create_project("harbor")?;
    let work = std::env::current_dir()?.join("work");
    std::fs::create_dir(&work)?;
    let source = "def refund():\n    return 1\n";
    std::fs::write(work.join("ledger.py"), source)?;
    for args in [
        vec!["init", "-q"],
        vec!["add", "ledger.py"],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "fixture",
        ],
    ] {
        let out = Command::new("git").current_dir(&work).args(args).output()?;
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    Links::link(&home, &work, &project.name)?;
    let state = State::open(&project)?;
    state.record(Did::AfterEdit { files: "ledger.py".into(), ids: vec!["n1*".into(), "n2".into()] })?;
    state.conn().execute(
        "INSERT INTO events(at,conversation,action,target,detail) VALUES(?1,'other','edit','ledger.py','')",
        [now()],
    )?;
    let hints = crate::cli::act::others_editing(&state, &["ledger.py".into()])?;
    assert_eq!(hints.len(), 1);
    assert!(hints[0].1.contains("ledger.py"));

    let pending = store::ask(
        &state,
        "codex:legacy",
        "Review receipt labels?",
        &json!({"op":"record_step","text":"Review receipt labels"}),
    )?;
    store::ask(
        &state,
        "other",
        "Review shipping labels?",
        &json!({"op":"record_step","text":"Review shipping labels"}),
    )?;
    // Known old note properties include both file-only and line/symbol
    // matches; a touched symbol had a trailing * in historical queue rows.
    std::fs::write(
        project.dir.join("scope.md"),
        "---\nid: n1\ntitle: Refund evidence\nfiles: [ledger.py]\nsymbols: [refund]\n---\n# Refund evidence\n",
    )?;
    std::fs::write(
        project.dir.join("file.md"),
        "---\nid: n2\ntitle: Ledger overview\nfiles: [ledger.py]\n---\n# Ledger overview\n",
    )?;
    std::fs::write(
        skills::dir(&project).join("refund.md"),
        "# Refund policy mismatch\n\nCheck the refund policy mismatch.\n",
    )?;
    let index = crate::index::Index::open(&project)?;
    let notes = CodeNotes::load(&index)?;
    let old_links = crate::code::notes::about_lines_by(&notes, "ledger.py", source, None);
    assert!(old_links.iter().any(|(n, symbol)| n.id == "n1" && *symbol));
    assert!(old_links.iter().any(|(n, symbol)| n.id == "n2" && !*symbol));
    assert!(notes.linked().any(|n| n.id == "n1"));
    assert!(crate::cli::skill::for_statusless_diagnostic(&index, &project, "Refund policy mismatch").is_some());
    assert!(crate::cli::skill::for_statusless_diagnostic(&index, &project, "Similar words only").is_none());
    let (code, _) = CodeIndex::open(&home, &project)?.expect("linked fixture code");
    let historic = crate::cli::run::code_state(&code);
    assert!(!historic.is_empty() && !historic.starts_with(crate::cli::run::CHECKED));

    // A real v1 edit observer, pointed at the very same fixture database,
    // appends an edit, but must not render or consume the 0.9 queues.
    let cx = Context { home, project: Some(project.clone()), cwd: work, budget: 1200 };
    observe_tool(
        &cx,
        &project,
        &state,
        &json!({"tool_name":"Edit","tool_input":{"file_path":"ledger.py"}}),
        Event::Tool,
    )?;
    let count = |action: &str| {
        state.conn().query_row("SELECT COUNT(*) FROM events WHERE action=?1", [action], |r| r.get::<_, i64>(0))
    };
    assert_eq!(count("after-edit-shown")?, 0);
    assert_eq!(count("skill-advisory")?, 0);
    assert!(!state.shown_to_me(&format!("ask:p{pending}"), 0)?);
    assert_eq!(store::open_asks(&state).len(), 2);
    // Only the reference reader gets to interpret how v0.9 would've
    // displayed those rows. This code does not ship in the executable.
    state.take_after_edit("ledger.py", true, |ids| {
        assert_eq!(ids, ["n1*", "n2"]);
        Ok(((), vec!["n1".to_owned(), "n2".to_owned()]))
    })?;
    assert_eq!(count("after-edit-shown")?, 1);
    assert!(state.shown_to_me("n1", 0)?);
    let old_asks = crate::decide::asks_for(&project, &state, "codex:legacy");
    assert_eq!(old_asks.len(), 1);
    assert!(old_asks[0].contains("Review receipt labels") && !old_asks[0].contains("shipping"));
    assert!(crate::decide::asks_for(&project, &state, "codex:legacy").is_empty());
    Ok(())
}
