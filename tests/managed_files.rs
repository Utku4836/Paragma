//! CLI acceptance using only a temporary home and checkout. No real user
//! profile, external provider, or tools running the fixture contents.

#![allow(clippy::disallowed_methods, reason = "tests make their own throwaway files")]

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
struct Sandbox {
    temp: tempfile::TempDir,
    work: PathBuf,
}
impl Sandbox {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("code");
        fs::create_dir(&work).unwrap();
        for name in ["profile", "tmp"] {
            fs::create_dir(temp.path().join(name)).unwrap();
        }
        let fixture = Self { temp, work };
        fixture.pg(&["open", "sample"], None, true);
        fixture
    }
    fn pg(&self, args: &[&str], input: Option<&str>, ok: bool) -> String {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_pg"));
        cmd.env_clear();
        for key in ["PATH", "WINDIR", "SystemRoot", "COMSPEC", "PATHEXT", "LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH"] {
            if let Some(val) = std::env::var_os(key) {
                cmd.env(key, val);
            }
        }
        let root = self.temp.path();
        let mut child = cmd
            .args(args)
            .current_dir(&self.work)
            .env("PARAGMA_HOME", root.join("memory"))
            .env("HOME", root.join("profile"))
            .env("USERPROFILE", root.join("profile"))
            .env("XDG_CONFIG_HOME", root.join("profile"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("TMPDIR", root.join("tmp"))
            .env("TEMP", root.join("tmp"))
            .env("TMP", root.join("tmp"))
            .env("PARAGMA_NO_SYNC", "1")
            .env("PARAGMA_NO_USAGE", "1")
            .env("PARAGMA_SLEEP", "off")
            .env("PARAGMA_VECTORS", "now")
            .env("PARAGMA_AUTONOMY", "off")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(s) = input {
            child.stdin.take().unwrap().write_all(s.as_bytes()).unwrap();
        }
        let got = child.wait_with_output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&got.stdout), String::from_utf8_lossy(&got.stderr));
        assert_eq!(got.status.success(), ok, "{args:?}\n{text}");
        text
    }
    fn project(&self) -> PathBuf {
        self.temp.path().join("memory/projects/sample")
    }
}
fn handle(s: &str) -> String {
    s.split_whitespace().find(|w| w.starts_with("file:")).unwrap().to_string()
}
fn pinned(s: &str) -> String {
    let field = s.lines().find_map(|l| l.strip_prefix("Source: ")).unwrap();
    field.split('#').next().unwrap().to_string()
}
#[test]
fn small_file_budgets_distinguish_matches_without_truncating_references() {
    let s = Sandbox::new();
    let name = "a-long-enough-source-filename-to-exceed-the-short-budget.txt";
    fs::write(s.work.join(name), "an approved line that is not in the title or filename\n").unwrap();
    let id = handle(&s.pg(&["write", "sources", "--file", name, "--attach"], None, true));
    s.pg(&["write", &id, "--description", "the approved plan"], None, true);
    for term in ["filename", "approved plan"] {
        let budget = (id.chars().count() * 2).div_ceil(7).to_string();
        let find = |size: &str| s.pg(&["find", "--files", term, "--budget", size], None, true);
        assert_eq!(find(&budget).trim(), id);
        assert_eq!(find("8").trim(), "");
        assert!(find("200").contains(name) && find("200").contains("the approved plan"));
    }
    assert_eq!(
        s.pg(&["find", "--files", "absent", "--budget", "20"], None, true).trim(),
        "No matching managed files in this project."
    );
}
#[test]
fn a_listing_says_how_many_files_it_left_out() {
    let s = Sandbox::new();
    let names: Vec<String> = (0..20).map(|i| format!("report-{i:02}.txt")).collect();
    for name in &names {
        fs::write(s.work.join(name), format!("{name}\n")).unwrap();
    }
    let mut args = vec!["write", "sources", "--attach"];
    for name in &names {
        args.extend(["--file", name]);
    }
    s.pg(&args, None, true);

    for (command, again) in [
        (vec!["find", "--files", "report"], "pg find --files \"report\" --budget 400"),
        (vec!["ls", "--files"], "pg ls --files --budget 400"),
    ] {
        let run = |size: &str| s.pg(&[command.as_slice(), &["--budget", size]].concat(), None, true);
        let short = run("200");
        let shown = short.lines().filter(|l| l.contains("report-") && !l.starts_with('+')).count();
        assert!(shown > 0 && shown < names.len(), "{short}");
        assert_eq!(short.lines().last().unwrap(), format!("+{} more: {again}", names.len() - shown));
        let full = run("4000");
        assert_eq!(full.lines().count(), names.len(), "{full}");
    }
}
#[test]
fn a_file_keeps_its_reference_through_descriptions_moves_and_new_versions() {
    let s = Sandbox::new();
    fs::write(s.work.join("model.py"), "one\nunique_evidence_line\n").unwrap();
    let keep = || s.pg(&["write", "brief", "--file", "model.py", "--attach"], None, true);
    let id = handle(&keep());
    assert_eq!(handle(&keep()), id, "the same file again is the same one");
    s.pg(&["write", "brief", "Replacement prose"], None, true);
    s.pg(&["write", "brief", "--append", "Another sentence"], None, true);
    let body = fs::read_to_string(s.project().join("brief.md")).unwrap();
    assert!(body.contains("Replacement prose") && body.contains("Another sentence") && body.contains("## Attachments"));
    let read = s.pg(&["read", "--attachment", &format!("{id}#line=2-2")], None, true);
    let old = pinned(&read);
    assert!(old.contains('@') && read.contains("unique_evidence_line"));
    // what it is: found by it, in files and in the notes
    s.pg(&["write", &id, "--title", "revenue model", "--description", "forecast of the cinnamon harbour"], None, true);
    assert!(s.pg(&["find", "--files", "cinnamon"], None, true).contains(&id));
    let found = s.pg(&["find", "cinnamon harbour forecast"], None, true);
    assert!(found.contains("model.py") && found.contains(&id), "{found}");
    s.pg(&["write", &id], None, false);
    assert!(!s.pg(&["find", "--files", "unique_evidence_line"], None, true).contains(&id));
    // changed and kept again: a new version, the old one still read
    fs::write(s.work.join("model.py"), "changed now\n").unwrap();
    let again = keep();
    assert!(again.contains("new version") && handle(&again) == id, "{again}");
    assert!(s.pg(&["read", "--attachment", &id], None, true).contains("changed now"));
    assert!(s.pg(&["read", "--attachment", &old], None, true).contains("unique_evidence_line"));
    assert!(s.pg(&["find", "--files", "cinnamon"], None, true).contains(&id), "its description stays");
    s.pg(&["mv", &id, "docs/revenue.py"], None, true);
    assert!(s.pg(&["ls", "--files"], None, true).contains("docs/revenue.py"));
    fs::create_dir_all(s.project().join("docs")).unwrap();
    fs::write(s.project().join("docs/already.py"), "other\n").unwrap();
    s.pg(&["mv", &id, "docs/already.py"], None, false);
    assert_eq!(fs::read_to_string(s.project().join("docs/already.py")).unwrap(), "other\n");
    assert!(s.pg(&["read", "--attachment", &old], None, true).contains("unique_evidence_line"));
}
#[test]
fn a_notes_description_is_kept_searched_and_listed() {
    let s = Sandbox::new();
    s.pg(
        &["write", "money/plan", "Rows and rows of numbers.", "--description", "yearly budget of the lighthouse"],
        None,
        true,
    );
    assert!(s.pg(&["find", "lighthouse budget"], None, true).contains("n1"));
    assert!(s.pg(&["ls", "money"], None, true).contains("yearly budget of the lighthouse"));
    s.pg(&["write", "money/plan", "Other numbers."], None, true);
    assert!(s.pg(&["ls", "money"], None, true).contains("lighthouse"), "a new body keeps it");
    s.pg(&["write", "money/plan", "--description", "budget of the bridge"], None, true);
    assert!(s.pg(&["ls", "money"], None, true).contains("budget of the bridge"));
    assert!(s.pg(&["read", "money/plan"], None, true).contains("Other numbers."));
    s.pg(&["write", "money/plan", "--description", ""], None, true);
    assert!(!s.pg(&["ls", "money"], None, true).contains("bridge"));
    s.pg(&["write", "money/none", "--description", "of nothing"], None, false);
}
#[test]
fn file_search_matches_equivalent_spellings_without_changing_source_evidence() {
    let s = Sandbox::new();
    fs::write(s.work.join("sample.txt"), "İzmir re\u{301}sume\u{301} kıyısı\nUnselected line\n").unwrap();
    let imported = s.pg(&["write", "sources", "--file", "sample.txt", "--attach"], None, true);
    let id = handle(&imported);
    s.pg(&["write", &id, "--title", "İstanbul Café", "--description", "plan"], None, true);
    for query in ["istanbul", "İstanbul", "cafe\u{301}", "café", "plan istanbul"] {
        assert!(s.pg(&["find", "--files", query], None, true).contains(&id), "{query}");
    }
    assert!(!s.pg(&["find", "--files", "izmir"], None, true).contains(&id));
    // Do not remove accents, conflate dotted and dotless i, combine distinct
    // evidence fields, or search arbitrary original bytes.
    for query in ["cafe", "plan résumé", "unselected", "absent"] {
        assert!(!s.pg(&["find", "--files", query], None, true).contains(&id), "{query}");
    }
    // A query's alternate spelling also works against an entirely ASCII card.
    fs::write(s.work.join("izmit.txt"), "plain source").unwrap();
    let ascii = handle(&s.pg(&["write", "ascii", "--file", "izmit.txt", "--attach"], None, true));
    assert!(s.pg(&["find", "--files", "İZMİT"], None, true).contains(&ascii));
}

#[test]
fn import_is_scoped_and_unknown_payloads_stay_inert() {
    let s = Sandbox::new();
    fs::write(s.work.join("opaque.bin"), [0, 4, 7, 255]).unwrap();
    fs::write(s.work.join("paper.md"), "# fixture\nmarker_within_original\n").unwrap();
    let before = s.pg(&["ls", "--files"], None, true);
    s.pg(&["write", "bundle", "--file", "missing.bin"], None, false);
    assert_eq!(before, s.pg(&["ls", "--files"], None, true));
    s.pg(&["write", "bundle", "--file", "opaque.bin", "--file", "paper.md"], None, true);
    let opaque = handle(&s.pg(&["find", "--files", "opaque"], None, true));
    let info = s.pg(&["read", "--attachment", &opaque], None, true);
    assert!(info.contains("4 bytes") && info.contains("no content preview"));
    s.pg(&["read", "--attachment", &format!("{opaque}#ocr")], None, false);
    let paper = handle(&s.pg(&["find", "--files", "paper"], None, true));
    assert!(s.pg(&["read", "--attachment", &paper], None, true).contains("marker_within_original"));
    let notes = s.pg(&["ls"], None, true);
    assert!(!notes.contains("marker_within_original"));
    s.pg(&["mv", &paper, "../paper.md"], None, false);
    fs::create_dir_all(s.temp.path().join("memory/user")).unwrap();
    let personal = s.temp.path().join("memory/user/private.txt");
    fs::write(&personal, "do not copy me").unwrap();
    s.pg(&["write", "bundle", "--file", personal.to_str().unwrap(), "--attach"], None, false);
    assert!(Path::new(&s.project()).join("bundle.md").is_file());
}

#[test]
fn citations_follow_owner_and_folder_without_inheriting_project_access() {
    let s = Sandbox::new();
    fs::write(s.work.join("minutes.txt"), "only this project\n").unwrap();
    s.pg(&["write", "meeting", "--file", "minutes.txt", "--attach"], None, true);
    let id = handle(&s.pg(&["ls", "--files"], None, true));
    let pin = pinned(&s.pg(&["read", "--attachment", &id], None, true));
    s.pg(&["mv", "meeting", "notes/meeting"], None, true);
    assert!(s.pg(&["read", "--attachment", &pin], None, true).contains("only this project"));
    s.pg(&["mv", &id, "notes/files/minutes.txt"], None, true);
    s.pg(&["mv", "notes/", "records/"], None, true);
    assert!(s.pg(&["read", "--attachment", &pin], None, true).contains("only this project"));
    assert!(s.pg(&["ls", "--files"], None, true).contains("records/notes/files/minutes.txt"));
    s.pg(&["rm", "records/notes/meeting"], None, true);
    s.pg(&["read", "--attachment", &pin], None, false);
    s.pg(&["mv", ".archive/records/notes/meeting", "restored/meeting"], None, true);
    assert!(s.pg(&["read", "--attachment", &pin], None, true).contains("only this project"));
    s.pg(&["open", "other", "--new"], None, true);
    s.pg(&["open", "sample"], None, true);
    s.pg(&["-p", "sample", "mv", "restored/meeting", "other/transferred"], None, false);
    assert!(s.pg(&["read", "--attachment", &pin], None, true).contains("only this project"));
}

#[test]
fn duplicate_owner_from_a_preserved_conflict_is_not_an_edit_target() {
    let s = Sandbox::new();
    fs::write(s.work.join("source.txt"), "same original, different note metadata").unwrap();
    let id = handle(&s.pg(&["write", "scope", "--file", "source.txt", "--attach"], None, true));
    let a = s.project().join("scope.md");
    let b = s.project().join("scope.conflict.md");
    let original = fs::read_to_string(&a).unwrap();
    let alternative = original.replace("title: scope", "title: separate review");
    fs::write(&b, &alternative).unwrap();
    s.pg(&["write", &id, "--title", "do not silently select a conflict"], None, false);
    s.pg(&["read", "--attachment", &id], None, false);
    assert_eq!(fs::read_to_string(&a).unwrap(), original);
    assert_eq!(fs::read_to_string(&b).unwrap(), alternative);
    s.pg(&["rm", "scope.conflict.md"], None, true);
    assert!(s.pg(&["read", "--attachment", &id], None, true).contains("same original"));
}

#[test]
fn rekeeping_after_an_owner_move_updates_the_original_reference_and_its_pins() {
    let s = Sandbox::new();
    let source = s.work.join("brief.txt");
    fs::write(&source, "first evidence\n").unwrap();
    let keep = |note: &str, ok| s.pg(&["write", note, "--file", "brief.txt", "--attach"], None, ok);
    let read = |id: &str| s.pg(&["read", "--attachment", id], None, true);
    let id = handle(&keep("notes/source", true));
    let first = pinned(&read(&id));
    s.pg(&["mv", "notes/source", "other/moved"], None, true);
    assert!(keep("other/moved", true).contains("the same (nothing copied)"));
    fs::write(&source, "second evidence\n").unwrap();
    assert_eq!(handle(&keep("other/moved", true)), id);
    let next = read(&id);
    assert!(next.contains("second evidence"));
    assert_ne!(pinned(&next), first);
    assert!(read(&first).contains("first evidence"));
    assert_eq!(s.pg(&["ls", "--files"], None, true).lines().count(), 1);
    assert_eq!(fs::read(s.project().join("notes/brief.txt")).unwrap(), b"second evidence\n");
    assert_eq!(fs::read(s.project().join("notes/brief.v1.txt")).unwrap(), b"first evidence\n");
    assert!(!s.project().join("other/brief.txt").exists());
}

#[test]
fn a_differently_restored_original_never_becomes_a_false_historical_revision() {
    let s = Sandbox::new();
    let source = s.work.join("evidence.txt");
    fs::write(&source, "authored evidence\n").unwrap();
    let keep = |ok| s.pg(&["write", "sources", "--file", "evidence.txt", "--attach"], None, ok);
    let id = handle(&keep(true));
    let first = pinned(&s.pg(&["read", "--attachment", &id], None, true));
    let note = s.project().join("sources.md");
    let before = fs::read(&note).unwrap();
    let physical = s.project().join("evidence.txt");
    // Ordinary restore with the right length but the wrong edition.
    fs::write(&physical, "restored evidence\n").unwrap();
    fs::write(&source, "candidate edition\n").unwrap();
    assert!(keep(false).contains("changed outside pg"));
    assert_eq!(fs::read(&note).unwrap(), before);
    assert_eq!(fs::read(&physical).unwrap(), b"restored evidence\n");
    assert_eq!(fs::read(&source).unwrap(), b"candidate edition\n");
    assert!(!s.project().join("evidence.v1.txt").exists());
    s.pg(&["read", "--attachment", &first], None, false);
    fs::remove_file(&physical).unwrap();
    assert!(keep(false).contains("is not there"));
    assert_eq!(fs::read(&note).unwrap(), before);
    assert!(!physical.exists() && !s.project().join("evidence.v1.txt").exists());
    // Bringing the right original back makes the normal write valid again.
    fs::write(&physical, "authored evidence\n").unwrap();
    assert_eq!(handle(&keep(true)), id);
    assert!(s.pg(&["read", "--attachment", &first], None, true).contains("authored evidence"));
    assert!(s.pg(&["read", "--attachment", &id], None, true).contains("candidate edition"));
}

#[test]
fn same_named_files_in_distinct_logical_folders_do_not_guess_a_revision_target() {
    let s = Sandbox::new();
    fs::write(s.work.join("brief.txt"), "first file\n").unwrap();
    fs::write(s.work.join("other.txt"), "second file\n").unwrap();
    s.pg(&["write", "notes", "--file", "brief.txt", "--file", "other.txt", "--attach"], None, true);
    let find = |q: &str| handle(&s.pg(&["find", "--files", q], None, true));
    let first = find("brief.txt");
    let other = find("other.txt");
    s.pg(&["mv", &other, "archive/brief.txt"], None, true);
    let owner = s.project().join("notes.md");
    let before = fs::read(&owner).unwrap();
    fs::write(s.work.join("brief.txt"), "unselected edit\n").unwrap();
    assert!(s.pg(&["write", "notes", "--file", "brief.txt", "--attach"], None, false).contains("several files"));
    assert_eq!(fs::read(&owner).unwrap(), before);
    assert!(s.pg(&["read", "--attachment", &first], None, true).contains("first file"));
    assert!(s.pg(&["read", "--attachment", &other], None, true).contains("second file"));
}
