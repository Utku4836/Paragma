#![allow(clippy::disallowed_methods, reason = "tests make their own throwaway files")]

use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

struct Fixture(tempfile::TempDir);
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        for dir in ["home", "temp", "memory", "code"] {
            fs::create_dir(root.path().join(dir)).unwrap();
        }
        let f = Self(root);
        f.pg(&["open", "atlas", "--goal", "Local synthetic managed file"]);
        fs::write(f.0.path().join("code/evidence.txt"), "initial bytes\n").unwrap();
        fs::write(f.0.path().join("code/appendix.txt"), "other data\n").unwrap();
        f.pg(&["write", "sources", "--file", "evidence.txt", "--attach"]);
        f.pg(&["write", "second", "--file", "appendix.txt", "--attach"]);
        f
    }
    fn cmd(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_pg"));
        cmd.env_clear();
        for k in ["PATH", "SystemRoot", "WINDIR", "ComSpec", "PATHEXT"] {
            if let Some(v) = std::env::var_os(k) {
                cmd.env(k, v);
            }
        }
        let r = self.0.path();
        cmd.current_dir(r.join("code"))
            .env("HOME", r.join("home"))
            .env("USERPROFILE", r.join("home"))
            .env("XDG_CONFIG_HOME", r.join("home"))
            .env("TMP", r.join("temp"))
            .env("TEMP", r.join("temp"))
            .env("TMPDIR", r.join("temp"))
            .env("PARAGMA_HOME", r.join("memory"))
            .env("PARAGMA_NO_SYNC", "1")
            .env("PARAGMA_VECTORS", "off")
            .env("PARAGMA_AUTONOMY", "off");
        cmd
    }
    fn pg(&self, args: &[&str]) -> String {
        let o = self.cmd().args(args).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    }
    fn reference(&self, name: &str) -> String {
        self.pg(&["ls", "--files"])
            .lines()
            .find(|l| l.contains(name))
            .unwrap()
            .split_whitespace()
            .find(|s| s.starts_with("file:"))
            .unwrap()
            .into()
    }
}

struct StdioMcp(Child, ChildStdin, BufReader<ChildStdout>, u64);
impl StdioMcp {
    fn new(f: &Fixture, extra: &[&str]) -> Self {
        let mut c = f
            .cmd()
            .args(["-p", "atlas", "mcp"])
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let w = c.stdin.take().unwrap();
        let r = BufReader::new(c.stdout.take().unwrap());
        Self(c, w, r, 0)
    }
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.3 += 1;
        writeln!(self.1, "{}", json!({"jsonrpc":"2.0","id":self.3,"method":method,"params":params})).unwrap();
        self.1.flush().unwrap();
        let mut line = String::new();
        assert_ne!(self.2.read_line(&mut line).unwrap(), 0, "stdio closed for {method}");
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["id"], self.3);
        v
    }
    fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.request("tools/call", json!({"name":name,"arguments":arguments}))
    }
}
impl Drop for StdioMcp {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn failed(v: &Value) -> bool {
    v.get("error").is_some() || v["result"]["isError"] == true
}

fn select(reference: &str) -> Value {
    json!({"scope":"project","project":"atlas","reference":reference})
}

fn change(reference: &str, expected: &Value, change: Value) -> Value {
    let mut v = select(reference);
    v["expected"] = expected.clone();
    v["change"] = change;
    v
}

#[test]
fn optional_file_mutation_is_per_file_per_operation_and_detects_changed_content_or_metadata() {
    let f = Fixture::new();
    let a = f.reference("evidence.txt");
    let b = f.reference("appendix.txt");
    let mut standard = StdioMcp::new(&f, &[]);
    let base = standard.request("tools/list", json!({}));
    assert_eq!(base["result"]["tools"].as_array().unwrap().len(), 11);
    assert!(failed(&standard.call("pg_file_edit_state", select(&a))));
    let mut read = StdioMcp::new(&f, &["--file-ref", &a, "--file-access", "metadata"]);
    let tools = read.request("tools/list", json!({}));
    assert!(tools.to_string().contains("pg_file_read") && !tools.to_string().contains("pg_file_edit"));
    assert!(!failed(&read.call("pg_file_read", json!({"scope":"project","reference":a,"representation":"metadata"}))));
    assert!(failed(
        &read.call("pg_file_edit", change(&a, &json!("unknown"), json!({"operation":"annotate","title":"blocked"})))
    ));
    assert!(failed(&read.call("pg", json!({"args":["write",a,"--title","blocked"]}))));
    assert!(failed(&read.call("pg_batch", json!({"calls":[["mv",a,"new.txt"]]}))));
    assert!(failed(&read.call("pg", json!({"args":["write","outside","--file","evidence.txt","--attach"]}))));
    assert!(failed(&read.call("pg", json!({"args":["batch",json!([["write",a,"--title","blocked"]]).to_string()]}))));

    let grants = [format!("annotate={a}"), format!("revise={a}"), format!("relocate={b}")];
    let mut edit = StdioMcp::new(
        &f,
        &["--file-mutation", &grants[0], "--file-mutation", &grants[1], "--file-mutation", &grants[2]],
    );
    let init = edit.request("initialize", json!({"protocolVersion":"2025-11-25"}));
    let caps = &init["result"]["capabilities"]["experimental"]["paragma/files"];
    assert_eq!(caps["read"], json!([]));
    assert_eq!(caps["mutation"]["grants"][&a], json!(["annotate", "revise"]));
    assert_eq!(caps["mutation"]["grants"][&b], json!(["relocate"]));
    assert!(!edit.request("tools/list", json!({})).to_string().contains("pg_file_read"));
    let mut bad = select(&a);
    bad["scope"] = json!("user");
    assert!(failed(&edit.call("pg_file_edit_state", bad)));
    let mut foreign = select(&a);
    foreign["project"] = json!("other");
    assert!(failed(&edit.call("pg_file_edit_state", foreign)));
    assert!(failed(&edit.call("pg_file_read", json!({"scope":"project","reference":a,"representation":"original"}))));

    let initial = edit.call("pg_file_edit_state", select(&a))["result"]["structuredContent"]["expected"].clone();
    assert!(initial.as_str().is_some_and(|s| s.len() == 64));
    assert!(failed(
        &edit.call("pg_file_edit", change(&a, &initial, json!({"operation":"relocate","destination":"denied.txt"})))
    ));
    assert!(!failed(
        &edit.call("pg_file_edit", change(&a, &initial, json!({"operation":"annotate","title":"Reviewed"})))
    ));
    assert!(failed(
        &edit.call("pg_file_edit", change(&a, &initial, json!({"operation":"revise","text":"bad old snapshot"})))
    ));
    assert!(f.pg(&["ls", "--files"]).contains("Reviewed"));
    let next = edit.call("pg_file_edit_state", select(&a))["result"]["structuredContent"]["expected"].clone();
    assert_ne!(initial, next);
    assert!(!failed(
        &edit.call("pg_file_edit", change(&a, &next, json!({"operation":"revise","text":"new edition\n"})))
    ));
    assert!(failed(&edit.call("pg_file_edit", change(&a, &next, json!({"operation":"annotate","title":"stale"})))));
    assert!(f.pg(&["read", "--attachment", &a]).contains("new edition"));
    assert_eq!(fs::read(f.0.path().join("code/evidence.txt")).unwrap(), b"initial bytes\n");

    let move_state = edit.call("pg_file_edit_state", select(&b))["result"]["structuredContent"]["expected"].clone();
    assert!(failed(&edit.call(
        "pg_file_edit",
        change(&b, &move_state, json!({"operation":"relocate","destination":"../other/denied.txt"}))
    )));
    assert!(!failed(&edit.call(
        "pg_file_edit",
        change(&b, &move_state, json!({"operation":"relocate","destination":"papers/moved.txt"}))
    )));
    assert!(f.pg(&["ls", "--files"]).contains("papers/moved.txt"));
    assert!(f.pg(&["read", "--attachment", &b]).contains("other data"));
}

#[test]
fn mutation_grants_need_an_explicit_project_and_valid_unique_operations() {
    let f = Fixture::new();
    let known = f.reference("evidence.txt");
    let valid = format!("revise={known}");
    for args in [
        vec!["mcp", "--file-mutation", &valid],
        vec!["-p", "atlas", "mcp", "--file-mutation", "revise=*"],
        vec!["-p", "atlas", "mcp", "--file-mutation", &valid, "--file-mutation", &valid],
        vec!["mcp", "--file-mutation", &valid, "--remote-config", "nonexistent.json"],
    ] {
        assert!(!f.cmd().args(args).stdin(Stdio::null()).output().unwrap().status.success());
    }
}

#[test]
fn legacy_markdown_remains_owned_by_its_note_after_logical_relocation() {
    let f = Fixture::new();
    // A 0.9.x on-disk card kept its Markdown right beside the note.
    let root = f.0.path().join("memory/projects/atlas");
    fs::write(root.join("marker.md"), "Attachment only; never an ordinary note.").unwrap();
    fs::write(root.join("legacy-owner.md"), "---\nid: n98\ntype: note\ntitle: Legacy owner\n---\n\n## Attachments\n\n- [marker.md](marker.md) · 40 B · 2026-10-01 · hash ac3081f533248644\n").unwrap();
    let id = f.reference("marker.md");
    let flag = format!("relocate={id}");
    let mut edit = StdioMcp::new(&f, &["--file-mutation", &flag]);
    let s = edit.call("pg_file_edit_state", select(&id));
    assert!(!failed(&s), "{s}");
    let expected = &s["result"]["structuredContent"]["expected"];
    assert!(!failed(
        &edit
            .call("pg_file_edit", change(&id, expected, json!({"operation":"relocate","destination":"new-marker.md"})))
    ));
    assert!(!f.0.path().join("memory/projects/atlas/new-marker.md").exists());
    assert!(f.0.path().join("memory/projects/atlas/marker.md").exists());
    assert!(f.pg(&["ls", "--files"]).contains("new-marker.md"));
    let db = rusqlite::Connection::open(root.join(".pg/index.db")).unwrap();
    assert!(
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM file_owners WHERE owner=?1 AND payload=?2)",
            ["legacy-owner.md", "marker.md"],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
    assert!(f.pg(&["read", "--attachment", &id]).contains("Attachment only"));
}

#[test]
fn rekeeping_a_file_after_a_local_mcp_revision_preserves_the_private_edition_and_pins() {
    let f = Fixture::new();
    let id = f.reference("evidence.txt");
    let other = f.reference("appendix.txt");
    let read = |ref_: &str| f.pg(&["read", "--attachment", ref_]);
    let pin = |output: &str| output.lines().find_map(|l| l.strip_prefix("Source: ")).unwrap().to_owned();
    let initial = pin(&read(&id));
    let side = read(&other);
    // The existing fixture starts with a visible original. A scoped MCP text
    // revision keeps the original there and stores the new edition privately.
    let mut edit = StdioMcp::new(&f, &["--file-mutation", &format!("revise={id}")]);
    let s = edit.call("pg_file_edit_state", select(&id));
    assert!(!failed(&s), "{s}");
    let msg = edit.call(
        "pg_file_edit",
        change(
            &id,
            &s["result"]["structuredContent"]["expected"],
            json!({"operation":"revise","text":"private middle edition\n"}),
        ),
    );
    assert!(!failed(&msg), "{msg}");
    drop(edit);
    let middle = pin(&read(&id));
    let root = f.0.path().join("memory/projects/atlas");
    let source = f.0.path().join("code/evidence.txt");
    fs::write(&source, "current edition\n").unwrap();
    let kept = f.pg(&["write", "sources", "--file", "evidence.txt", "--attach"]);
    assert!(kept.contains(&id) && kept.contains("new version"), "{kept}");
    assert!(read(&id).contains("current edition"));
    assert!(read(&middle).contains("private middle edition"));
    assert!(read(&initial).contains("initial bytes"));
    assert_eq!(read(&other), side);
    assert_eq!(f.pg(&["ls", "--files"]).lines().count(), 2);
    assert_eq!(fs::read(root.join("evidence.txt")).unwrap(), b"initial bytes\n");
    assert!(!root.join("evidence-2.txt").exists());
}
