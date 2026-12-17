//! Disposable two-project fixtures. The Personal Brain never reads an
//! installed account, past conversation or the actual user's preferences.

use serde_json::{Value, json};
use std::{
    fs,
    io::Write as _,
    path::PathBuf,
    process::{Command, Stdio},
};
use tempfile::TempDir;

struct Fixture(TempDir);

impl Fixture {
    fn new() -> Self {
        let f = Self(tempfile::tempdir().unwrap());
        for dir in ["harbor", "orchard", "profile", "tmp"] {
            fs::create_dir(f.0.path().join(dir)).unwrap();
        }
        for code in ["harbor", "orchard"] {
            f.pg(code, &["open", code], true);
        }
        f
    }

    fn prefs(&self) -> PathBuf {
        self.0.path().join("memory/preferences.md")
    }

    fn cli(&self, code: &str) -> Command {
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
            .env("GIT_CONFIG_GLOBAL", profile.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("TMPDIR", &tmp)
            .env("TEMP", &tmp)
            .env("TMP", &tmp)
            .env("PARAGMA_HOME", self.0.path().join("memory"))
            .env("PARAGMA_SESSION", format!("test-{code}"))
            .env("PARAGMA_NO_USAGE", "1")
            .env("PARAGMA_NO_SYNC", "1")
            .env("PARAGMA_LOOK", "off")
            .env("PARAGMA_SLEEP", "off")
            .env("PARAGMA_AUTONOMY", "off")
            .current_dir(self.0.path().join(code));
        c
    }

    fn pg(&self, code: &str, args: &[&str], success: bool) -> String {
        let out = self.cli(code).args(args).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.success(), success, "{args:?}\n{text}\n{err}");
        format!("{text}{err}")
    }

    fn mcp(&self, messages: &[Value]) -> String {
        let mut child = self.cli("orchard").arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        for v in messages {
            writeln!(input, "{v}").unwrap();
        }
        drop(input);
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{:?}", out.status);
        String::from_utf8(out.stdout).unwrap()
    }

    fn add(&self, text: &str) -> String {
        self.pg("harbor", &["personal", "add", text, "--source", "Example feedback", "--origin", "stated"], true)
    }
}

const ORIGINAL: &str = "Prefer emerald calendar labels";
const CORRECTED: &str = "Prefer cobalt calendar labels";
const PROJECT_FACT: &str = "Harbor uses lattice staging";

#[test]
fn personal_scope_works_across_projects_without_indexing_project_facts_or_preferences() {
    let f = Fixture::new();
    f.pg("harbor", &["write", "--decision", PROJECT_FACT], true);
    assert!(f.add(ORIGINAL).contains("p1"));
    for code in ["harbor", "orchard"] {
        let found = f.pg(code, &["personal", "find", "emerald"], true);
        assert!(found.contains(ORIGINAL) && found.contains("stated by the user"), "{found}");
        assert!(!f.pg(code, &["open"], true).contains(ORIGINAL));
        assert!(!f.pg(code, &["find", "emerald calendar"], false).contains(ORIGINAL));
        assert!(!f.pg(code, &["personal", "find", "lattice"], false).contains(PROJECT_FACT));
    }
}

#[test]
fn corrections_keep_identity_and_rejections_remove_the_old_text_from_lookup() {
    let f = Fixture::new();
    f.pg("harbor", &["personal", "add", ORIGINAL, "--origin", "inferred", "--source", "Draft example"], true);
    let old = f.pg("orchard", &["personal", "show", "p1"], true);
    assert!(old.contains("agent inference") && old.contains("Draft example"));
    f.pg("orchard", &["personal", "edit", "p1", CORRECTED, "--origin", "stated", "--source", "User correction"], true);
    assert!(!f.pg("harbor", &["personal", "find", "emerald"], false).contains(ORIGINAL));
    let new = f.pg("harbor", &["personal", "show", "p1"], true);
    assert!(new.contains(CORRECTED) && new.contains("stated by the user") && new.contains("User correction"));
    assert!(new.contains("created:") && new.contains("updated:"));
    f.pg("orchard", &["personal", "remove", "p1"], true);
    f.pg("harbor", &["personal", "find", "cobalt"], false);
    assert!(f.add("Prefer postcards").contains("p2"));
}

#[test]
fn categories_and_tags_can_be_renamed_merged_and_moved_without_changing_ids() {
    let f = Fixture::new();
    for (axis, label) in [("category", "Writing"), ("category", "Design"), ("tag", "Web"), ("tag", "Docs")] {
        f.pg("harbor", &["personal", axis, "add", label], true);
    }
    f.pg(
        "harbor",
        &[
            "personal",
            "add",
            ORIGINAL,
            "--origin",
            "stated",
            "--source",
            "Example feedback",
            "--category",
            "Writing",
            "--tag",
            "web",
            "--tag",
            "Docs",
        ],
        true,
    );
    f.pg("harbor", &["personal", "category", "remove", "Writing"], false);
    f.pg("orchard", &["personal", "category", "rename", "Writing", "Copy"], true);
    f.pg("harbor", &["personal", "category", "merge", "Copy", "Design"], true);
    f.pg("orchard", &["personal", "tag", "merge", "Web", "Docs"], true);
    let text = f.pg("harbor", &["personal", "find", "emerald", "--category", "design", "--tag", "docs"], true);
    assert!(text.contains("p1"));
    f.pg("harbor", &["personal", "move", "p1", "General"], true);
    f.pg("orchard", &["personal", "tag", "remove", "Docs"], true);
    let text = f.pg("harbor", &["personal", "show", "p1"], true);
    assert!(text.contains("category: General") && text.contains("tags: none") && text.contains(ORIGINAL), "{text}");
}

#[test]
fn one_file_preserves_legacy_cue_and_excludes_structured_preferences_from_project_mcp() {
    let f = Fixture::new();
    let legacy = "Use concise descriptions.\r\nDo not repeat headings.\r\n";
    fs::write(f.prefs(), legacy).unwrap();
    assert!(f.pg("harbor", &["open"], true).contains("Use concise descriptions."));
    f.pg("orchard", &["personal", "list"], true);
    assert_eq!(fs::read_to_string(f.prefs()).unwrap(), legacy);
    f.add(ORIGINAL);
    let on_disk = fs::read_to_string(f.prefs()).unwrap();
    assert!(on_disk.contains(ORIGINAL) && on_disk.contains("Use concise descriptions."));
    assert!(f.pg("orchard", &["personal", "cue"], true).contains("Do not repeat headings."));
    let output = f.mcp(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"pg","arguments":{"args":["personal","show","p1"]}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"pg","arguments":{"args":["batch","[[\"personal\",\"show\",\"p1\"]]"]}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"pg_batch","arguments":{"calls":[["personal","show","p1"]]}}}),
    ]);
    assert!(!output.contains(ORIGINAL), "{output}");
    assert!(output.contains("not project MCP"), "{output}");
    f.pg("harbor", &["personal", "cue", "--clear"], true);
    assert!(!f.pg("orchard", &["open"], true).contains("Use concise descriptions."));
    assert!(f.pg("harbor", &["personal", "show", "p1"], true).contains(ORIGINAL));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(f.prefs()).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn workspace_documents_keep_their_normal_name_and_local_personal_commands_stay_explicit() {
    let f = Fixture::new();
    let doc = f.0.path().join("harbor/preferences.md");
    fs::write(&doc, "# Project document\n\nReview the harbor's map layer choices.\n").unwrap();
    f.add(ORIGINAL);
    let found = f.pg("harbor", &["read", "preferences.md"], true);
    assert!(found.contains("Review the harbor's map layer choices"));
    let local = f.pg("harbor", &["personal", "show", "p1"], true);
    assert!(local.contains(ORIGINAL));
}

#[test]
fn core_uses_scoped_explicit_personal_commands() {
    let f = Fixture::new();
    let core = f.pg("harbor", &["skill"], true);
    assert!(core.contains("pg personal find") && core.contains("pg personal show"));
    assert!(core.contains("not project records") && core.contains("only at the owner's request"));
    assert!(core.contains("do not collect or preload") && core.contains("Honor existing outbound sharing permissions"));
}

#[test]
fn malformed_personal_file_is_not_replaced() {
    let f = Fixture::new();
    let text = "<!-- paragma:personal 1 -->\nnot valid data";
    fs::write(f.prefs(), text).unwrap();
    f.pg("harbor", &["personal", "category", "add", "Design"], false);
    assert_eq!(fs::read_to_string(f.prefs()).unwrap(), text);
}

#[test]
fn parallel_writers_keep_both_preferences() {
    let f = Fixture::new();
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(|| f.add(ORIGINAL));
        let b = s.spawn(|| f.add(CORRECTED));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(a, b);
    assert!(f.pg("orchard", &["personal", "find", "emerald"], true).contains(ORIGINAL));
    assert!(f.pg("orchard", &["personal", "find", "cobalt"], true).contains(CORRECTED));
}
