//! CLI acceptance using only a temporary home and checkout. No real user
//! profile, external provider, or tools running the fixture contents.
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
            .env("PARAGMA_LOOK", "off")
            .env("PARAGMA_SLEEP", "off")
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
    let id = handle(&s.pg(&["write", "sources", "--import-files", name, "--apply-files"], None, true));
    s.pg(&["write", &id, "--excerpt", "line=1-1"], None, true);
    let pin = pinned(&s.pg(&["read", "--attachment", &id], None, true));
    let cite = format!("{pin}#line=1-1");

    for (term, reference) in [("filename", id.as_str()), ("approved line", cite.as_str())] {
        let budget = (reference.chars().count() * 2).div_ceil(7).to_string();
        let find = |size: &str| s.pg(&["find", "--files", term, "--budget", size], None, true);
        assert_eq!(find(&budget).trim(), reference);
        assert_eq!(find("10").trim(), "1 matching file; raise --budget.");
        assert!(find("0").is_empty());
        assert!(find("200").contains(name));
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
    let mut args = vec!["write", "sources", "--apply-files"];
    for name in &names {
        args.extend(["--import-files", name]);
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
fn file_citations_survive_annotation_relocation_and_versioned_edit() {
    let s = Sandbox::new();
    fs::write(s.work.join("model.py"), "one\nunique_evidence_line\n").unwrap();
    let preview = s.pg(&["write", "brief", "--import-files", "model.py"], None, true);
    assert!(preview.contains("Preview only"));
    assert!(!s.project().join("brief.md").exists());
    let first = s.pg(&["write", "brief", "--import-files", "model.py", "--apply-files"], None, true);
    let id = handle(&first);
    let second = s.pg(&["write", "brief", "--import-files", "model.py", "--apply-files"], None, true);
    assert_eq!(handle(&second), id);
    s.pg(&["write", "brief", "Replacement prose"], None, true);
    s.pg(&["write", "brief", "--append", "Another sentence"], None, true);
    let body = fs::read_to_string(s.project().join("brief.md")).unwrap();
    assert!(body.contains("Replacement prose") && body.contains("Another sentence") && body.contains("## Attachments"));
    let anchor = format!("{id}#line=2-2");
    let read = s.pg(&["read", "--attachment", &anchor], None, true);
    let old = pinned(&read);
    assert!(old.contains('@'));
    assert!(read.contains("unique_evidence_line"));
    s.pg(&["write", &id, "--title", "revenue model", "--file-tags", "finance,example"], None, true);
    assert!(s.pg(&["find", "--files", "finance"], None, true).contains(&id));
    assert!(!s.pg(&["find", "--files", "unique_evidence_line"], None, true).contains(&id));
    s.pg(&["write", &id, "--excerpt", "line=99-100", "--caption", "not a real source"], None, false);
    s.pg(&["write", &id, "--excerpt", "line=2-2"], None, true);
    assert!(s.pg(&["find", "--files", "unique_evidence_line"], None, true).contains(&format!("{old}#line=2-2")));
    s.pg(&["mv", &id, "docs/revenue.py"], None, true);
    assert!(!s.project().join("docs/revenue.py").exists());
    assert!(s.pg(&["ls", "--files"], None, true).contains("docs/revenue.py"));
    fs::create_dir_all(s.project().join("docs")).unwrap();
    fs::write(s.project().join("docs/already.py"), "other\n").unwrap();
    s.pg(&["mv", &id, "docs/already.py"], None, false);
    assert_eq!(fs::read_to_string(s.project().join("docs/already.py")).unwrap(), "other\n");
    assert!(s.pg(&["read", "--attachment", &format!("{old}#line=2-2")], None, true).contains("unique_evidence_line"));
    s.pg(&["write", &old, "--replace-text", "-"], Some("changed now\n"), true);
    assert!(s.pg(&["read", "--attachment", &id], None, true).contains("changed now"));
    assert!(s.pg(&["read", "--attachment", &old], None, true).contains("unique_evidence_line"));
    assert!(!s.pg(&["find", "--files", "unique_evidence_line"], None, true).contains(&id));
    s.pg(&["write", &old, "--replace-text", "-"], Some("stale overwrite\n"), false);
    s.pg(&["write", &id, "--forget-excerpts"], None, true);
    assert_eq!(fs::read_to_string(s.work.join("model.py")).unwrap(), "one\nunique_evidence_line\n");
}
#[test]
fn file_search_matches_equivalent_spellings_without_changing_source_evidence() {
    let s = Sandbox::new();
    fs::write(s.work.join("sample.txt"), "İzmir re\u{301}sume\u{301} kıyısı\nUnselected line\n").unwrap();
    let imported = s.pg(&["write", "sources", "--import-files", "sample.txt", "--apply-files"], None, true);
    let id = handle(&imported);
    s.pg(&["write", &id, "--title", "İstanbul Café", "--file-tags", "plan"], None, true);
    for query in ["istanbul", "İstanbul", "cafe\u{301}", "café", "plan istanbul"] {
        assert!(s.pg(&["find", "--files", query], None, true).contains(&id), "{query}");
    }
    assert!(!s.pg(&["find", "--files", "izmir"], None, true).contains(&id));
    s.pg(&["write", &id, "--excerpt", "line=1-1"], None, true);
    let pin = pinned(&s.pg(&["read", "--attachment", &id], None, true));
    for query in ["izmir résumé", "re\u{301}sume\u{301}", "kıyısı", "re\u{301}sum"] {
        let result = s.pg(&["find", "--files", query], None, true);
        assert!(result.contains(&format!("{pin}#line=1-1")), "{query}: {result}");
        assert!(result.contains("local adapter"));
    }
    let source = s.pg(&["read", "--attachment", &format!("{pin}#line=1-1")], None, true);
    assert!(source.contains("İzmir re\u{301}sume\u{301} kıyısı"));
    // Do not remove accents, conflate dotted and dotless i, combine distinct
    // evidence fields, or search arbitrary original bytes.
    for query in ["cafe", "kiyisi", "plan résumé", "unselected", "absent"] {
        assert!(!s.pg(&["find", "--files", query], None, true).contains(&id), "{query}");
    }
    // A query's alternate spelling also works against an entirely ASCII card.
    fs::write(s.work.join("izmit.txt"), "plain source").unwrap();
    let ascii = handle(&s.pg(&["write", "ascii", "--import-files", "izmit.txt", "--apply-files"], None, true));
    assert!(s.pg(&["find", "--files", "İZMİT"], None, true).contains(&ascii));
}

#[test]
fn import_is_scoped_and_unknown_payloads_stay_inert() {
    let s = Sandbox::new();
    fs::write(s.work.join("opaque.bin"), [0, 4, 7, 255]).unwrap();
    fs::write(s.work.join("paper.md"), "# fixture\nmarker_within_original\n").unwrap();
    let before = s.pg(&["ls", "--files"], None, true);
    s.pg(&["write", "bundle", "--import-files", "opaque.bin", "missing.bin", "--apply-files"], None, false);
    assert_eq!(before, s.pg(&["ls", "--files"], None, true));
    s.pg(&["write", "bundle", "--import-files", "opaque.bin", "paper.md", "--apply-files"], None, true);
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
    s.pg(&["write", "bundle", "--import-files", personal.to_str().unwrap(), "--apply-files"], None, false);
    assert!(Path::new(&s.project()).join("bundle.md").is_file());
}

#[test]
fn intake_receipt_binds_source_bytes_and_owner_revision() {
    let s = Sandbox::new();
    let src = s.work.join("example.txt");
    fs::write(&src, "reviewed content").unwrap();
    let ask = || {
        s.pg(&["write", "inputs", "--import-files", "example.txt"], None, true)
            .split_whitespace()
            .find(|w| w.len() == 64 && w.bytes().all(|b| b.is_ascii_hexdigit()))
            .unwrap()
            .to_owned()
    };
    let old = ask();
    fs::write(&src, "different source").unwrap();
    s.pg(&["write", "inputs", "--import-files", "example.txt", "--apply-files", "--expect-files", &old], None, false);
    assert!(!s.project().join("inputs.md").exists());
    let observed = ask();
    s.pg(&["write", "inputs", "new work elsewhere"], None, true);
    s.pg(
        &["write", "inputs", "--import-files", "example.txt", "--apply-files", "--expect-files", &observed],
        None,
        false,
    );
    let ticket = ask();
    let id = handle(&s.pg(
        &["write", "inputs", "--import-files", "example.txt", "--apply-files", "--expect-files", &ticket],
        None,
        true,
    ));
    assert!(s.pg(&["read", "--attachment", &id], None, true).contains("different source"));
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
    let id = handle(&s.pg(&["write", "scope", "--import-files", "source.txt", "--apply-files"], None, true));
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
