//! Public entry points, isolated local memory, no provider or network.
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};
use tempfile::TempDir;
struct Case {
    tmp: TempDir,
}
impl Case {
    fn new() -> Self {
        let v = Self { tmp: tempfile::tempdir().unwrap() };
        for key in ["orchard", "harbor", "studio", "home", "temp"] {
            fs::create_dir(v.tmp.path().join(key)).unwrap();
        }
        v
    }
    fn command(&self, cwd: &str) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_pg"));
        c.env_clear();
        for k in ["PATH", "SystemRoot", "WINDIR", "ComSpec", "PATHEXT"] {
            if let Some(val) = std::env::var_os(k) {
                c.env(k, val);
            }
        }
        for (k, dir) in [
            ("HOME", "home"),
            ("USERPROFILE", "home"),
            ("TMPDIR", "temp"),
            ("TEMP", "temp"),
            ("TMP", "temp"),
            ("PARAGMA_HOME", "memory"),
        ] {
            c.env(k, self.tmp.path().join(dir));
        }
        c.env("PARAGMA_NO_USAGE", "1")
            .env("PARAGMA_NO_SYNC", "1")
            .env("PARAGMA_SLEEP", "off")
            .env("PARAGMA_VECTORS", "now")
            .env("PARAGMA_AUTONOMY", "off")
            .env("PARAGMA_LOOK", "off")
            .current_dir(self.tmp.path().join(cwd));
        c
    }
    fn pg(&self, cwd: &str, args: &[&str], ok: bool) -> String {
        let output = self.command(cwd).args(args).output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert_eq!(output.status.success(), ok, "{args:?}: {text}");
        text
    }
    fn record(&self, project: &str, path: &str) -> PathBuf {
        self.tmp.path().join("memory/projects").join(project).join(path)
    }
}

#[test]
fn a_project_hears_another_over_a_bridge_as_it_is_now() {
    let c = Case::new();
    for p in ["orchard", "harbor", "studio"] {
        c.pg(p, &["open", p, "--goal", &format!("Work on the indigo {p}")], true);
    }
    c.pg("orchard", &["write", "policy", "Keep the indigo ferry offline in winter."], true);
    c.pg("orchard", &["write", "--error", "ferry engine stalled at dock", "--fix", "Drain the fuel line"], true);
    let search = |p: &str| c.pg(p, &["find", "is the indigo ferry offline in winter"], p == "orchard");
    assert!(
        !c.command("harbor")
            .args(["find", "indigo ferry offline"])
            .output()
            .unwrap()
            .stdout
            .windows(9)
            .any(|w| w == b"orchard:n")
    );

    let built = c.pg("harbor", &["link", "--with", "orchard"], true);
    assert!(built.contains("harbor hears orchard now"), "{built}");
    let found = c.pg("harbor", &["find", "is the indigo ferry offline in winter"], true);
    assert!(found.contains("orchard:n1") && found.contains("offline in winter"), "{found}");
    assert!(!found.contains("Work on the indigo orchard"), "the other's goal stays there: {found}");
    assert!(c.pg("harbor", &["read", "orchard:n1"], true).contains("offline in winter"));
    assert!(c.pg("harbor", &["open"], true).contains("hears also: orchard"));
    assert!(c.pg("harbor", &["link"], true).contains("harbor hears: orchard"));
    // as it is now, not as it was when the bridge was built
    c.pg("orchard", &["write", "policy", "The indigo ferry runs in winter too since May."], true);
    assert!(c.pg("harbor", &["find", "is the indigo ferry offline in winter"], true).contains("runs in winter too"));
    // its own first, one way only, and no further
    c.pg("harbor", &["write", "ferry", "The indigo ferry of the harbor sails in winter."], true);
    let found = c.pg("harbor", &["find", "does the indigo ferry sail in winter"], true);
    assert!(found.find("[n1 note]").unwrap() < found.find("orchard:n1").unwrap(), "{found}");
    assert!(!search("orchard").contains("harbor:"));
    c.pg("studio", &["link", "--with", "harbor"], true);
    let far = c.pg("studio", &["find", "does the indigo ferry sail in winter"], true);
    assert!(far.contains("harbor:n1") && !far.contains("orchard:"), "{far}");

    c.pg("harbor", &["link", "--without", "orchard"], true);
    assert!(!c.pg("harbor", &["find", "does the indigo ferry sail in winter"], true).contains("orchard:"));
    let both = c.pg("harbor", &["link", "--with", "orchard", "--both"], true);
    assert!(both.contains("harbor hears orchard now") && both.contains("orchard hears harbor now"), "{both}");
    // personal memory is no project, a name must be one, and what is gone says what took its place
    c.pg("harbor", &["link", "--with", "User"], false);
    c.pg("harbor", &["link", "--with", "harbor"], false);
    assert!(c.pg("orchard", &["link", "--share", "n1", "--with-project", "harbor"], false).contains("pg link --with"));
}

#[test]
fn typed_edges_are_inspectable_from_both_ends_without_exporting_other_notes() {
    let c = Case::new();
    c.pg("orchard", &["open", "orchard"], true);
    c.pg("orchard", &["write", "apple", "Orchard planting"], true);
    c.pg("orchard", &["write", "map", "Map of the orchard"], true);
    c.pg("orchard", &["link", "--graph", "n1", "--to", "n2", "--relation", "supports"], true);
    c.pg("orchard", &["open", "--step", "Check [[n1]] before watering"], true);
    let work = c.pg("orchard", &["link", "--graph", "step:1"], true);
    assert!(work.contains("step:1 —mentions→ n1 [project.md#Steps:1]"), "{work}");
    let origin = c.pg("orchard", &["link", "--graph", "n1"], true);
    assert!(origin.contains("recorded: n1 —supports→ n2 [apple.md:graph_edges]"), "{origin}");
    assert!(origin.contains("backlink: step:1 —mentions→ n1 [project.md#Steps:1]"), "{origin}");
    let inbound = c.pg("orchard", &["link", "--graph", "n2"], true);
    assert!(inbound.contains("backlink: n1 —supports→ n2 [apple.md:graph_edges]"), "{inbound}");
    c.pg("orchard", &["link", "--graph", "n1", "--to", "n2", "--relation", "supports", "--unlink"], true);
    assert!(!c.pg("orchard", &["link", "--graph", "n2"], true).contains("backlink: n1 —supports"));
    let original_after_revoke = fs::read(c.record("orchard", "apple.md")).unwrap();
    assert!(!String::from_utf8_lossy(&original_after_revoke).contains("graph_edges:"));
    c.pg("orchard", &["link", "--graph", "n1", "--to", "n2", "--relation", "supports", "--unlink"], true);
    assert_eq!(fs::read(c.record("orchard", "apple.md")).unwrap(), original_after_revoke);
    c.pg("orchard", &["link", "--graph", "n1", "--to", "n1", "--relation", "supports"], false);
}

#[test]
fn brief_finds_imported_decision_and_names_its_reason_and_open_step() {
    let c = Case::new();
    c.pg("orchard", &["open", "orchard", "--step", "check the local ferry"], true);
    let p = c.record("orchard", "decisions");
    fs::create_dir_all(&p).unwrap();
    for n in 10..40 {
        fs::write(p.join(format!("future-{n}.md")),format!("---\nid: d{n}\ntype: decision\ntitle: Ferry maps\ndate: 2090-01-01\nstatus: active\n---\n## Decision\nUse a future ferry instead\n")).unwrap();
    }
    assert!(c.pg("orchard", &["read", "d10"], true).contains("Use a future ferry instead"));
    let future_only = c.pg("orchard", &["open"], true);
    assert!(
        !future_only.contains("Recent recorded decision:") && !future_only.contains("Use a future ferry instead"),
        "{future_only}"
    );
    for (file, id, status, basis) in [
        ("active", "d5", "active", "The island has no cell service"),
        ("old", "d6", "superseded", "Bad historical reason"),
    ] {
        fs::write(p.join(format!("{file}.md")),format!("---\nid: {id}\ntype: decision\ntitle: Ferry maps\ndate: 2025-01-01\nstatus: {status}\n---\n## Decision\nKeep maps local\n\n## Why\n{basis}\n")).unwrap();
    }
    let brief = c.pg("orchard", &["open"], true);
    assert!(brief.contains("d5 · Keep maps local [decisions/active.md#Decision]"), "{brief}");
    assert!(brief.contains("Why: The island has no cell service [decisions/active.md#Why]"), "{brief}");
    assert!(brief.contains("check the local ferry [project.md#Steps]"), "{brief}");
    assert!(!brief.contains("Bad historical reason") && !brief.contains("Use a future ferry instead"), "{brief}");
    c.pg(
        "orchard",
        &["write", "--decision", "Use paper vouchers at the orchard", "--why", "The scanner is in repair"],
        true,
    );
    let ready = c.pg("orchard", &["open"], true);
    assert!(
        ready
            .lines()
            .any(|l| l.starts_with("Recent recorded decision:") && l.contains("Use paper vouchers at the orchard")),
        "{ready}"
    );
    assert!(!ready.contains("Use a future ferry instead"), "{ready}");
}

fn imported(c: &Case, n: usize, title: &str, body: &str) {
    let dir = c.record("orchard", "decisions");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join(format!("d{n}.md")),
        format!("---\nid: d{n}\ntype: decision\ntitle: {title}\ndate: 2025-01-02\n---\n{body}"),
    )
    .unwrap();
}

fn partial_imports(c: &Case, first: usize, end: usize) {
    for n in first..=end {
        let body = match n % 3 {
            0 => "## Why\nNot a statement.",
            1 => "## Decision\n  \n## Why\nA reason alone is not a decision.",
            _ => "## Decision\n\n## Decision\nDuplicate heading is not the first statement.",
        };
        imported(c, n, "Incomplete import", body);
    }
}

fn assert_cargo(c: &Case) {
    let out = c.pg("orchard", &["open"], true);
    assert!(out.contains("d2 · Hold cargo for 45 days [decisions/d2.md#Decision]"), "{out}");
    assert!(out.contains("Why: The ferry is late [decisions/d2.md#Why]"), "{out}");
    assert!(out.contains("Possible conflict: d2 and d1"), "{out}");
    assert!(!out.contains("Duplicate heading is not the first statement"), "{out}");
}

fn cargo_project() -> Case {
    let c = Case::new();
    c.pg("orchard", &["open", "orchard"], true);
    imported(&c, 1, "Cargo", "## Decision\nHold cargo for 30 days");
    imported(&c, 2, "Cargo", "##  deCiSion  \nHold cargo for 45 days\n\n## Why\nThe ferry is late");
    c
}

#[test]
fn brief_filters_incomplete_sources_before_the_shortlist_and_updates_after_edits() {
    let c = cargo_project();
    let mut next = 3;
    for incomplete in [23, 24, 25, 128] {
        partial_imports(&c, next, incomplete + 2);
        next = incomplete + 3;
        assert_cargo(&c);
    }
    imported(&c, 130, "Complete now", "## Decision\nKeep a signed receipt");
    let out = c.pg("orchard", &["open"], true);
    assert!(out.contains("d130 · Keep a signed receipt") && out.contains("Why: not recorded"), "{out}");
    imported(&c, 130, "Complete now", "## Why\nWithdrawn");
    assert_cargo(&c);
}

#[test]
fn early_complete_legacy_winner_does_not_hide_a_conflict_below_incomplete_imports() {
    let c = Case::new();
    c.pg("orchard", &["open", "orchard"], true);
    imported(&c, 1, "Cargo", "## Decision\nHold cargo for 30 days");
    partial_imports(&c, 2, 24);
    imported(&c, 25, "Cargo", "## Decision\nHold cargo for 45 days\n## Why\nThe ferry is late");

    let evidence = || {
        c.pg("orchard", &["open"], true)
            .lines()
            .filter(|s| {
                ["Recent recorded decision:", "Why:", "Possible conflict:"].iter().any(|label| s.starts_with(label))
            })
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let fresh = evidence();
    assert!(fresh.iter().any(|s| s.starts_with("Possible conflict: d25 and d1")), "{fresh:?}");
    let db = rusqlite::Connection::open(c.record("orchard", ".pg/index.db")).unwrap();
    db.execute_batch("ALTER TABLE notes DROP COLUMN has_decision").unwrap();
    let first = evidence();
    let second = evidence();
    assert_eq!((first, second), (fresh.clone(), fresh));
}

#[test]
fn legacy_index_refills_once_then_resumes_without_rebuilding_or_claiming_an_empty_history() {
    let c = cargo_project();
    partial_imports(&c, 3, 27);
    assert!(c.pg("orchard", &["read", "d2"], true).contains("Hold cargo for 45 days"));
    let db_path = c.record("orchard", ".pg/index.db");
    let db = rusqlite::Connection::open(&db_path).unwrap();
    // A pre-upgrade index has vectors, but not the optional derived column.
    let vector: Vec<u8> = db
        .query_row(
            "SELECT v.vec FROM chunks c JOIN vectors v ON v.key = c.key WHERE c.path='decisions/d2.md' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    db.execute_batch("CREATE TABLE chunk_writes(n INTEGER); CREATE TRIGGER witness_chunk_write AFTER INSERT ON chunks BEGIN INSERT INTO chunk_writes VALUES(1); END; ALTER TABLE notes DROP COLUMN has_decision").unwrap();
    assert_cargo(&c);
    // A rebuild would drop the trigger or write new chunks, even if the
    // recomputed vectors happened to contain the same bytes.
    let retained: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='witness_chunk_write') AND NOT EXISTS(SELECT 1 FROM chunk_writes)", [], |r|r.get(0)).unwrap();
    assert!(retained);
    let after: Vec<u8> = db
        .query_row(
            "SELECT v.vec FROM chunks c JOIN vectors v ON v.key = c.key WHERE c.path='decisions/d2.md' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(vector, after);
    partial_imports(&c, 28, 88);
    c.pg("orchard", &["read", "d2"], true);
    db.execute("UPDATE notes SET has_decision=NULL WHERE kind='decision'", []).unwrap();
    let limited = c.pg("orchard", &["open"], true);
    assert!(
        limited.contains("older records may exist") && !limited.contains("or recent decision recorded."),
        "{limited}"
    );
    assert_cargo(&c);
    // A misleading positive in the derived cache alone is never evidence.
    db.execute("UPDATE notes SET has_decision=1 WHERE id='d88'", []).unwrap();
    assert_cargo(&c);
}

#[test]
fn updating_an_older_decision_keeps_its_original_place_in_the_brief() {
    let c = Case::new();
    c.pg("orchard", &["open", "orchard"], true);
    let old = ["write", "--decision", "Use a green envelope for garden receipts", "--title", "Receipt envelopes"];
    assert!(c.pg("orchard", &old, true).contains("d1 (decision created)"));
    let new = ["write", "--decision", "Measure launch tide at midday on Tuesdays", "--title", "Tide schedule"];
    assert!(c.pg("orchard", &new, true).contains("d2 (decision created)"));
    let mut edit = old.to_vec();
    edit.extend(["--why", "Accounting has changed filing systems"]);
    let result = c.pg("orchard", &edit, true);
    assert!(result.contains("d1 (decision updated"), "{result}");
    let brief = c.pg("orchard", &["open"], true);
    assert!(brief.contains("Recent recorded decision: d2 · Measure launch tide"), "{brief}");
}

#[test]
fn a_normal_backup_keeps_records_not_device_grants() {
    let c = Case::new();
    c.pg("orchard", &["open", "orchard"], true);
    c.pg("harbor", &["open", "harbor"], true);
    c.pg("orchard", &["write", "policy", "Check ferry hours."], true);
    c.pg("orchard", &["link", "--share", "n1", "--with-project", "harbor", "--views", "graph,find,brief"], true);
    let dir = c.tmp.path().join("backups");
    c.pg("orchard", &["sync", "backup", dir.to_str().unwrap()], true);
    let archive = fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|x| x.path())
        .find(|p| p.extension().is_some_and(|s| s == "zip"))
        .unwrap();
    let zip = zip::ZipArchive::new(fs::File::open(&archive).unwrap()).unwrap();
    assert!(zip.file_names().map(Result::unwrap).any(|p| p.ends_with("/orchard/policy.md")));
    assert!(!zip.file_names().map(Result::unwrap).any(|p| p.split('/').any(|s| s == ".pg" || s == "state.db")));
    let restored = Case::new();
    restored.pg("studio", &["sync", "restore", archive.to_str().unwrap()], true);
    assert!(restored.pg("studio", &["-p", "orchard", "read", "n1"], true).contains("Check ferry hours"));
    assert!(!restored.pg("studio", &["-p", "harbor", "link", "--graph", "bridges"], true).contains("orchard:n1"));
}

#[test]
fn local_mcp_can_inspect_a_record_graph_without_granting_bridge_or_file_access() {
    let c = Case::new();
    c.pg("orchard", &["open", "orchard"], true);
    c.pg("harbor", &["open", "harbor"], true);
    c.pg("orchard", &["write", "policy", "Board at the north quay"], true);
    c.pg("orchard", &["write", "map", "Waterway map"], true);
    c.pg("orchard", &["link", "--graph", "n1", "--to", "n2", "--relation", "supports"], true);
    fs::write(c.tmp.path().join("orchard/ferry.txt"), "A managed payload.").unwrap();
    c.pg("orchard", &["write", "card", "--file", "ferry.txt", "--attach"], true);
    assert!(c.pg("orchard", &["link", "--graph", "n3"], true).contains("—includes→"));
    let mut cl = c
        .command("orchard")
        .args(["-p", "orchard", "mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut input = cl.stdin.take().unwrap();
        for (id, method, params) in [
            (1, "initialize", json!({"protocolVersion":"2025-11-25"})),
            (2, "tools/list", json!({})),
            (3, "tools/call", json!({"name":"pg_read","arguments":{"target":"n1","graph":true}})),
            (
                4,
                "tools/call",
                json!({"name":"pg","arguments":{"args":["link","--share","n1","--with-project","harbor"]}}),
            ),
            (5, "tools/call", json!({"name":"pg_read","arguments":{"target":"n1"}})),
            (6, "tools/call", json!({"name":"pg_read","arguments":{"target":"n3","graph":true}})),
        ] {
            writeln!(input, "{}", json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})).unwrap();
        }
    }
    let out = cl.wait_with_output().unwrap();
    assert!(out.status.success());
    let mut responses = std::collections::BTreeMap::new();
    for line in String::from_utf8(out.stdout).unwrap().lines() {
        let v: Value = serde_json::from_str(line).unwrap();
        responses.insert(v["id"].as_i64().unwrap(), v);
    }
    let tools = responses[&2]["result"]["tools"].as_array().unwrap();
    let schema = tools.iter().find(|t| t["name"] == "pg_read").unwrap();
    assert_eq!(schema["inputSchema"]["properties"]["graph"]["type"], "boolean");
    assert!(responses[&3]["result"]["content"][0]["text"].as_str().unwrap().contains("n1 —supports→ n2"));
    assert!(responses[&4]["error"].is_object() || responses[&4]["result"]["isError"] == true);
    assert!(responses[&5]["result"]["content"][0]["text"].as_str().unwrap().contains("Board at the north quay"));
    let card_graph = responses[&6]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        card_graph.contains("orchard:n3") && !card_graph.contains("—includes→") && !card_graph.contains("ferry.txt"),
        "{card_graph}"
    );
    assert!(!c.pg("harbor", &["link", "--graph", "bridges"], true).contains("orchard:n1"));
}
