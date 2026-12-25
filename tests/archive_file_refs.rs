//! The original and a recreated folder can both keep a file of the same
//! name. Restoring one must preserve evidence in both. No network or user data.
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
};
use tempfile::tempdir;

#[test]
fn restoring_an_archive_follows_the_moved_editions_not_the_recreated_folder() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    for dir in ["work", "home", "tmp"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    let project = root.join("memory/projects/atlas");
    let command = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_pg"));
        cmd.env_clear();
        for key in ["PATH", "SystemRoot", "WINDIR", "COMSPEC", "PATHEXT", "LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH"] {
            if let Some(v) = std::env::var_os(key) {
                cmd.env(key, v);
            }
        }
        cmd.current_dir(root.join("work"))
            .env("HOME", root.join("home"))
            .env("USERPROFILE", root.join("home"))
            .env("TMPDIR", root.join("tmp"))
            .env("TEMP", root.join("tmp"))
            .env("TMP", root.join("tmp"))
            .env("PARAGMA_HOME", root.join("memory"))
            .env("PARAGMA_NO_USAGE", "1")
            .env("PARAGMA_NO_SYNC", "1")
            .env("PARAGMA_VECTORS", "off")
            .env("PARAGMA_SLEEP", "off");
        cmd
    };
    let pg = |args: &[&str]| {
        let result = command().args(args).output().unwrap();
        assert!(result.status.success(), "{args:?}: {}", String::from_utf8_lossy(&result.stderr));
        String::from_utf8(result.stdout).unwrap()
    };
    let keep = |owner: &str, name: &str, text: &str| {
        fs::write(root.join("work").join(name), text).unwrap();
        pg(&["write", owner, "--file", name, "--attach"])
            .split_whitespace()
            .find(|word| word.starts_with("file:"))
            .unwrap()
            .to_owned()
    };
    let read = |id: &str| pg(&["read", "--attachment", id]);
    let pin = |id: &str| {
        read(id).lines().find_map(|l| l.strip_prefix("Source: ")).unwrap().split('#').next().unwrap().to_owned()
    };

    pg(&["open", "atlas"]);
    let outside = keep("dept/old", "shared.txt", "first archived edition\n");
    let older = pin(&outside);
    assert_eq!(keep("dept/old", "shared.txt", "second archived edition\n"), outside);
    // This owner is now outside dept, but both physical editions stayed inside.
    pg(&["mv", "dept/old", "elsewhere/old"]);
    let revised = keep("dept/revised", "brief.txt", "visible earlier edition\n");
    let revised_old = pin(&revised);
    // Use the real isolated local MCP edit grant for this single file;
    // its new physical edition is hidden, but shares the old visible label.
    revise(command(), &revised);
    let revised_current = pin(&revised);
    pg(&["mv", "dept/revised", "elsewhere/revised"]);
    let inside = keep("dept/inside", "kept.txt", "this owner is restored\n");
    let archive_twin = keep("dept/inside", "twin.txt", "identical in both folders\n");
    pg(&["write", "anchor", "Keep note IDs distinct."]);
    pg(&["rm", "dept/"]);
    let live = keep("dept/new", "shared.txt", "first live edition\n");
    let live_old = pin(&live);
    assert_eq!(keep("dept/new", "shared.txt", "second live edition\n"), live);
    let solo = keep("dept/other", "solo.txt", "no archived counterpart\n");
    let live_twin = keep("dept/other", "twin.txt", "identical in both folders\n");
    let live_paths =
        ["dept/new.md", "dept/other.md", "dept/shared.txt", "dept/shared.v1.txt", "dept/solo.txt", "dept/twin.txt"];
    let before = live_paths.map(|p| fs::read(project.join(p)).unwrap());

    pg(&["mv", ".archive/dept/", "restored/"]);
    for (id, text) in [
        (&outside, "second archived edition"),
        (&older, "first archived edition"),
        (&inside, "this owner is restored"),
        (&revised_current, "hidden current edition"),
        (&revised_old, "visible earlier edition"),
        (&live, "second live edition"),
        (&archive_twin, "identical in both folders"),
        (&live_twin, "identical in both folders"),
        (&live_old, "first live edition"),
        (&solo, "no archived counterpart"),
    ] {
        assert!(read(id).contains(text), "{id} should still show {text}");
    }
    assert_eq!(before, live_paths.map(|p| fs::read(project.join(p)).unwrap()));
    let listing = pg(&["ls", "--files"]);
    let restored = listing.lines().find(|l| l.contains(&revised)).unwrap();
    assert!(restored.contains("restored/dept/brief.txt"), "{listing}");
    assert_eq!(fs::read(project.join("restored/dept/brief.txt")).unwrap(), b"visible earlier edition\n");
}

fn revise(mut cmd: Command, reference: &str) {
    // Kill/wait even if an assertion fails; only this synthetic stdio process.
    struct Close(Child);
    impl Drop for Close {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let child = cmd
        .args(["-p", "atlas", "mcp", "--file-mutation", &format!("revise={reference}")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut server = Close(child);
    let mut input = server.0.stdin.take().unwrap();
    let mut output = BufReader::new(server.0.stdout.take().unwrap());
    let mut call = |id: u64, name: &str, arguments: Value| {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}})
        )
        .unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        assert_ne!(output.read_line(&mut line).unwrap(), 0);
        let got: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(got["id"], id);
        assert!(got.get("error").is_none() && got["result"]["isError"] != true, "{got}");
        got["result"].clone()
    };
    let select = json!({"scope":"project","project":"atlas","reference":reference});
    let state = call(1, "pg_file_edit_state", select.clone());
    let mut edit = select;
    edit["expected"] = state["structuredContent"]["expected"].clone();
    edit["change"] = json!({"operation":"revise","text":"hidden current edition\n"});
    call(2, "pg_file_edit", edit);
}
