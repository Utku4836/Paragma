//! The public CLI validates a whole date before writing notes or attachments.
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

struct Fixture(TempDir);
impl Fixture {
    fn new() -> Self {
        let f = Self(tempfile::tempdir().unwrap());
        for dir in ["work", "home", "tmp"] {
            fs::create_dir(f.0.path().join(dir)).unwrap();
        }
        f.ok(&["open", "orchard"]);
        f
    }
    fn work(&self) -> PathBuf {
        self.0.path().join("work")
    }
    fn project(&self) -> PathBuf {
        self.0.path().join("memory/projects/orchard")
    }
    fn note(&self, name: &str) -> String {
        fs::read_to_string(self.project().join(format!("{name}.md"))).unwrap()
    }
    fn run(&self, args: &[&str]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_pg"));
        cmd.env_clear();
        for k in ["PATH", "SystemRoot", "WINDIR", "ComSpec", "PATHEXT"] {
            if let Some(value) = std::env::var_os(k) {
                cmd.env(k, value);
            }
        }
        for (k, dir) in [
            ("HOME", "home"),
            ("USERPROFILE", "home"),
            ("TMPDIR", "tmp"),
            ("TMP", "tmp"),
            ("TEMP", "tmp"),
            ("PARAGMA_HOME", "memory"),
        ] {
            cmd.env(k, self.0.path().join(dir));
        }
        cmd.env("PARAGMA_NO_USAGE", "1")
            .env("PARAGMA_NO_SYNC", "1")
            .env("PARAGMA_SLEEP", "off")
            .env("PARAGMA_VECTORS", "off")
            .current_dir(self.work())
            .args(args)
            .output()
            .unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let r = self.run(args);
        assert!(r.status.success(), "{args:?}: {}", String::from_utf8_lossy(&r.stderr));
        String::from_utf8(r.stdout).unwrap()
    }
    fn snapshot(&self) -> (BTreeMap<PathBuf, Option<Vec<u8>>>, i64) {
        fn visit(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let p = entry.unwrap().path();
                if p.file_name().is_some_and(|n| n == ".pg") {
                    continue;
                }
                let key = p.strip_prefix(root).unwrap().to_owned();
                if p.is_dir() {
                    out.insert(key, None);
                    visit(root, &p, out);
                } else {
                    out.insert(key, Some(fs::read(&p).unwrap()));
                }
            }
        }
        let root = self.project();
        let mut bytes = BTreeMap::new();
        visit(&root, &root, &mut bytes);
        let db = rusqlite::Connection::open(root.join(".pg/state.db")).unwrap();
        let writes = db.query_row("SELECT COUNT(*) FROM events WHERE action='write'", [], |r| r.get(0)).unwrap();
        (bytes, writes)
    }
    fn rejected_unchanged(&self, args: &[&str], code: i32) {
        let before = self.snapshot();
        let r = self.run(args);
        assert_eq!(r.status.code(), Some(code), "{args:?}: {}", String::from_utf8_lossy(&r.stderr));
        assert_eq!(self.snapshot(), before, "{args:?} changed content or recorded a write");
    }
}

#[test]
fn invalid_dates_never_partially_write_a_note_or_its_other_metadata() {
    let f = Fixture::new();
    f.ok(&["write", "existing", "Original body.", "--due", "2030-01-01"]);
    for invalid in ["2027-02-29", "2028-02-29junk", "2026-04-31", "2027-02-99", "+999999w", ""] {
        f.rejected_unchanged(&["write", "existing", "--due", invalid], 2);
        f.rejected_unchanged(&["write", "new-note", "New body.", "--due", invalid], 2);
    }
    let bad = "2027-02-99";
    f.rejected_unchanged(
        &[
            "write",
            "existing",
            "Replacement body.",
            "--title",
            "Changed title",
            "--asked",
            "How does this work?",
            "--description",
            "Changed description",
            "--due",
            bad,
        ],
        2,
    );
    f.rejected_unchanged(&["write", "existing", "--title", "Changed title", "--due", bad], 2);
    f.rejected_unchanged(&["write", "existing", "--asked", "What is this?", "--due", bad], 2);
    f.rejected_unchanged(&["write", "existing", "--description", "Changed description", "--due", bad], 2);
    f.rejected_unchanged(&["batch", "[[\"write\",\"batch-new\",\"Text\",\"--due\",\"2027-02-99\"]]"], 7);
}

#[test]
fn invalid_or_inapplicable_deadlines_never_copy_or_annotate_a_file_or_create_a_folder() {
    let f = Fixture::new();
    fs::write(f.work().join("evidence.txt"), "Synthetic file.\n").unwrap();
    f.rejected_unchanged(&["write", "new-file", "--file", "evidence.txt", "--attach", "--due", "2027-02-99"], 2);
    f.rejected_unchanged(&["write", "new-folder/", "Text", "--due", "2028-02-29"], 2);
    f.rejected_unchanged(&["write", "--asked", "Question", "--due", "2028-02-29"], 2);
    let kept = f.ok(&["write", "kept", "--file", "evidence.txt", "--attach"]);
    let reference = kept.split_whitespace().find(|s| s.starts_with("file:")).unwrap();
    for date in ["2027-02-99", "2028-02-29"] {
        f.rejected_unchanged(&["write", reference, "--title", "Changed file title", "--due", date], 2);
    }
    assert_eq!(fs::read_to_string(f.work().join("evidence.txt")).unwrap(), "Synthetic file.\n");
}

#[test]
fn valid_dates_and_combinations_keep_the_intended_values_and_invalid_imports_stay_untouched() {
    let f = Fixture::new();
    f.ok(&["write", "existing", "Original body.", "--due", "0004-02-29"]);
    assert!(f.note("existing").contains("due: 0004-02-29"));
    f.rejected_unchanged(&["write", "existing/", "--due", "2028-02-29"], 3);
    f.rejected_unchanged(&["write", "Not a valid title selector", "--title", "New title", "--due", "2028-02-29"], 3);
    f.ok(&[
        "write",
        "n1",
        "--title",
        "New title",
        "--asked",
        "What is the note?",
        "--description",
        "New description",
        "--due",
        "2028-02-29",
    ]);
    let valid = f.note("existing");
    for field in [
        "title: New title",
        "asked: [What is the note?]",
        "description: New description",
        "due: 2028-02-29",
        "Original body.",
    ] {
        assert!(valid.contains(field), "{valid}");
    }
    f.ok(&["write", "existing", "--due", "+7d"]);
    assert!(f.note("existing").lines().any(|l| l.starts_with("due: ")));
    f.ok(&["write", "existing", "--due", "none"]);
    assert!(!f.note("existing").contains("due:"));
    f.ok(&["write", "existing", "--title", "Standalone title"]);
    f.ok(&["write", "existing", "--asked", "Standalone asked"]);
    let standalone = f.note("existing");
    assert!(standalone.contains("title: Standalone title") && standalone.contains("Standalone asked"));
    f.ok(&["write", "mixed", "Body.", "--title", "Body title", "--due", "2030-01-01"]);
    assert!(f.note("mixed").contains("title: Body title") && f.note("mixed").contains("due: 2030-01-01"));
    fs::write(f.work().join("evidence.txt"), "Synthetic file.\n").unwrap();
    f.ok(&["write", "kept", "--file", "evidence.txt", "--attach", "--due", "2030-01-02"]);
    assert!(f.note("kept").contains("due: 2030-01-02") && f.note("kept").contains("## Attachments"));
    assert_eq!(fs::read_to_string(f.project().join("evidence.txt")).unwrap(), "Synthetic file.\n");
    f.ok(&["batch", "[[\"write\",\"batch-valid\",\"Text\",\"--due\",\"2030-01-03\"]]"]);
    assert!(f.note("batch-valid").contains("due: 2030-01-03"));

    let raw = "---\nid: n90\ntype: note\ntitle: Invalid imported date\ndue: 2027-02-29\n---\nLegacy source.\n";
    fs::write(f.project().join("legacy.md"), raw).unwrap();
    let listed = f.ok(&["ls", "--due"]);
    assert!(listed.contains("2030-01-01"));
    assert!(!listed.contains("2027-02-29") && !listed.contains("Invalid imported date"));
    assert_eq!(f.note("legacy"), raw);

    // Older hand-written quoted values can include surrounding whitespace.
    let spaced =
        "---\nid: n91\ntype: note\ntitle: Imported spaced date\ndue: \" 2028-02-29 \"\n---\nLegacy valid source.\n";
    fs::write(f.project().join("spaced.md"), spaced).unwrap();
    let listed = f.ok(&["ls", "--due"]);
    assert!(listed.contains("2028-02-29") && listed.contains("Imported spaced date"), "{listed}");
    assert_eq!(f.note("spaced"), spaced);
}

#[test]
fn a_qualified_note_or_rule_keeps_its_scope_after_a_combined_metadata_edit() {
    let f = Fixture::new();
    f.ok(&["write", "here", "Orchard body."]);
    f.ok(&["write", "--rule", "Keep the blue switch off."]);
    f.ok(&["open", "harbor", "--new"]);
    f.ok(&["write", "there", "Harbor body."]);
    f.ok(&["write", "--rule", "Keep the north gate closed."]);
    f.ok(&["open", "orchard"]);
    let here = f.note("here");
    let here_rules = f.note("rules");
    assert!(here.contains("id: n1") && here_rules.contains("r1:"));
    let harbor = f.project().with_file_name("harbor");
    let old_there = fs::read_to_string(harbor.join("there.md")).unwrap();
    assert!(old_there.contains("id: n1"));
    f.ok(&[
        "write",
        "harbor:n1",
        "--title",
        "Harbor title",
        "--asked",
        "What is at the harbor?",
        "--due",
        "2028-02-29",
    ]);
    let there = fs::read_to_string(harbor.join("there.md")).unwrap();
    assert!(
        there.contains("title: Harbor title")
            && there.contains("What is at the harbor?")
            && there.contains("due: 2028-02-29")
    );
    // Existing valid rule-ref operations address that rule's owning note.
    f.ok(&[
        "write",
        "harbor:r1",
        "--title",
        "Harbor rules title",
        "--asked",
        "When is the gate closed?",
        "--due",
        "2028-02-29",
    ]);
    let rules = fs::read_to_string(harbor.join("rules.md")).unwrap();
    assert!(
        rules.contains("title: Harbor rules title")
            && rules.contains("asked_r1: [When is the gate closed?]")
            && rules.contains("due: 2028-02-29")
    );
    assert!(rules.contains("r1: Keep the north gate closed."));
    assert_eq!(f.note("here"), here);
    assert_eq!(f.note("rules"), here_rules);
}
