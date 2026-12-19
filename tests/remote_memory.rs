//! Synthetic local service and application entry points. No hosting setup,
//! real identity, external service, private notes or credential inheritance.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::Write,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};

const OWNER: &str = "fixture-owner-7e5b29f0ba7b31bb";
const READER: &str = "fixture-reader-5431d43318d78d4";
const UNCERTAIN: &str = "fixture-choice-e6dd1985c5565f53";
const URL_SOURCE: &str = "fixture-account/Atlas";

fn digest(token: &str) -> String {
    format!("{:x}", Sha256::digest(token))
}
fn private_file(p: &Path, data: &[u8]) {
    let mut f = tempfile::NamedTempFile::new_in(p.parent().unwrap()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.as_file().set_permissions(fs::Permissions::from_mode(0o600)).unwrap();
    }
    f.write_all(data).unwrap();
    f.persist(p).unwrap();
}

fn client(token: &str, id: &str, project: Value, user: Value) -> Value {
    json!({"client_id":id,"subject":format!("synthetic-{id}"),"expires_at":4102444800i64,
        "github_owner_id":if id=="reader"{26}else{17},"project_repository_owner_id":17,"device_sha256":digest(token),"project_source_id":50,
        "project_source_repository":URL_SOURCE,"project":project,"user":user,"user_context":!user.is_null()})
}
fn binding(write: bool, replicate: bool, candidates: Value, choice: Option<u64>) -> Value {
    let publish = write && replicate && candidates[0]["source"].as_u64().is_some();
    json!({"read":true,"write":write,"replicate":replicate,"publish_brief":publish,"owner_choice":choice,"candidates":candidates})
}
fn candidate(id: u64, alias: &str, repo: &str, source: Option<u64>) -> Value {
    json!({"id":id,"alias":alias,"repository":repo,"owner":17,"source":source})
}
fn grants(choice: Option<u64>) -> Vec<Value> {
    let p = candidate(80, "Warehouse", "fixture-account/Atlas-memory", Some(50));
    let q = candidate(81, "Alternate", "fixture-account/Atlas-backup", Some(50));
    let u = candidate(90, "Owner", "fixture-account/Owner-vault", None);
    vec![
        client(OWNER, "owner", binding(true, true, json!([p]), None), binding(true, true, json!([u]), None)),
        client(READER, "reader", binding(false, false, json!([p]), None), Value::Null),
        client(UNCERTAIN, "choice", binding(false, false, json!([p, q]), choice), Value::Null),
    ]
}

struct Files(tempfile::TempDir);
impl Files {
    fn new() -> Self {
        let d = tempfile::tempdir().unwrap();
        for dir in ["home", "tmp", "store", "checkout", "memory"] {
            fs::create_dir(d.path().join(dir)).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(d.path().join("store"), fs::Permissions::from_mode(0o700)).unwrap();
        }
        Self(d)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    fn child(&self, program: &Path) -> Command {
        let mut c = Command::new(program);
        c.env_clear();
        for key in ["PATH", "SystemRoot", "WINDIR", "ComSpec", "PATHEXT"] {
            if let Some(v) = std::env::var_os(key) {
                c.env(key, v);
            }
        }
        let home = self.path("home");
        let tmp = self.path("tmp");
        c.env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("XDG_CONFIG_HOME", &home)
            .env("TMPDIR", &tmp)
            .env("TMP", &tmp)
            .env("TEMP", &tmp)
            .env("GIT_CONFIG_GLOBAL", home.join("config"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PARAGMA_HOME", self.path("memory"))
            .env("PARAGMA_LOOK", "off")
            .env("PARAGMA_AUTONOMY", "off")
            .env("PARAGMA_NO_SYNC", "1")
            .env("PARAGMA_NO_USAGE", "1")
            .current_dir(self.path("checkout"));
        c
    }
    fn out(&self, exe: &Path, args: &[&str]) -> Output {
        self.child(exe).args(args).output().unwrap()
    }
    fn pg(&self, args: &[&str]) -> String {
        let o = self.out(Path::new(env!("CARGO_BIN_EXE_pg")), args);
        assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    }
}

struct Server<'a> {
    files: &'a Files,
    port: u16,
    child: Child,
}
impl<'a> Server<'a> {
    fn start(files: &'a Files) -> Self {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        drop(socket);
        let config = files.path("service.json");
        let mut s = Self {
            files,
            port,
            child: {
                write_config(files, port, grants(None));
                files
                    .child(Path::new(env!("CARGO_BIN_EXE_pg")))
                    .args(["mcp", "--remote-config"])
                    .arg(config)
                    .stdout(Stdio::null())
                    .stderr(File::create(files.path("server.log")).unwrap())
                    .spawn()
                    .unwrap()
            },
        };
        let until = Instant::now() + Duration::from_secs(6);
        while Instant::now() < until {
            assert!(s.child.try_wait().unwrap().is_none(), "{}", fs::read_to_string(files.path("server.log")).unwrap());
            if s.post("mcp", None, None, json!({})).0 == 401 {
                return s;
            }
            std::thread::sleep(Duration::from_millis(35));
        }
        panic!("fixture listener did not start")
    }
    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}/{path}", self.port)
    }
    fn post(&self, path: &str, token: Option<&str>, version: Option<&str>, body: Value) -> (u16, Value) {
        let mut c = self.files.child(Path::new("curl"));
        c.args([
            "--disable",
            "--noproxy",
            "*",
            "--silent",
            "--max-time",
            "2",
            "-H",
            "Content-Type: application/json",
            "-H",
            "Accept: application/json, text/event-stream",
            "-w",
            "\n%{http_code}",
        ]);
        if let Some(t) = token {
            c.args(["-H", &format!("Authorization: Bearer {t}")]);
        }
        if let Some(v) = version {
            c.args(["-H", &format!("Mcp-Protocol-Version: {v}")]);
            if v == "2026-07-28" {
                c.args(["-H", &format!("Mcp-Method: {}", body["method"].as_str().unwrap())]);
                if let Some(name) = body["params"]["name"].as_str() {
                    c.args(["-H", &format!("Mcp-Name: {name}")]);
                }
            }
        }
        let out = c.args(["--data-binary", &body.to_string(), &self.url(path)]).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let Some((body, status)) = text.rsplit_once('\n') else { return (0, Value::Null) };
        (status.parse().unwrap(), serde_json::from_str(body).unwrap_or(Value::Null))
    }
    fn tool(&self, token: &str, name: &str, args: Value) -> Value {
        let (code,data)=self.post("mcp",Some(token),Some("2026-07-28"),json!({"jsonrpc":"2.0","id":9,"method":"tools/call",
            "params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"local fixture","version":"1"},"io.modelcontextprotocol/clientCapabilities":{}},"name":name,"arguments":args}}));
        assert_eq!(code, 200, "{name}: {data}");
        data["result"].clone()
    }
}
impl Drop for Server<'_> {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn write_config(files: &Files, port: u16, clients: Vec<Value>) {
    private_file(&files.path("service.json"),&serde_json::to_vec(&json!({"listen":format!("127.0.0.1:{port}"),
        "resource":format!("http://127.0.0.1:{port}/mcp"),"storage":files.path("store").canonicalize().unwrap(),"fixture":true,"clients":clients})).unwrap());
}

fn write_args(operation: &str, path: &str, expected: i64, text: &str) -> Value {
    json!({"operation":format!("fixture-note-{operation}"),"path":path,"expected_revision":expected,"markdown":text})
}

#[test]
fn modern_and_legacy_remote_tools_use_the_enrolled_scope_and_owner_choice() {
    let host = Files::new();
    let server = Server::start(&host);
    let legacy = server.post(
        "mcp",
        Some(READER),
        None,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
    );
    assert_eq!(legacy.0, 200);
    assert_eq!(legacy.1["result"]["protocolVersion"], "2025-11-25");
    let modern_unknown=server.post("mcp",Some(READER),Some("2026-07-28"),json!({"jsonrpc":"2.0","id":3,"method":"resources/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}));
    assert_eq!(modern_unknown.0, 404);
    assert_eq!(modern_unknown.1["error"]["code"], -32601);
    let legacy_unknown =
        server.post("mcp", Some(READER), Some("2025-11-25"), json!({"jsonrpc":"2.0","id":4,"method":"resources/list"}));
    assert_eq!(legacy_unknown.0, 200);
    assert_eq!(legacy_unknown.1["error"]["code"], -32601);
    let tools =
        server.post("mcp", Some(READER), Some("2025-11-25"), json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).1;
    let tools = tools["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "pg_read"));
    assert!(tools.iter().all(|t| !matches!(t["name"].as_str(), Some("pg" | "pg_write" | "pg_user_read"))));
    let remote_write = write_args("project-first", "notes/quay.md", 0, "# Quay\nKeep the west ramp open.");
    let first = server.tool(OWNER, "pg_write", remote_write.clone());
    assert_eq!(first["structuredContent"]["status"], "written");
    assert_eq!(server.tool(OWNER, "pg_write", remote_write)["structuredContent"], first["structuredContent"]);
    let reader_write = server.tool(
        READER,
        "pg_write",
        write_args("reader-draft", "notes/reader-draft.md", 0, "Ordinary local draft."),
    );
    assert_eq!(reader_write["isError"], true);
    let reader_note = server.tool(OWNER, "pg_read", json!({"path":"notes/reader-draft.md"}));
    assert_eq!(reader_note["structuredContent"], json!({"note":null}));
    assert_eq!(
        server.tool(READER, "pg_read", json!({"path":"notes/quay.md"}))["structuredContent"]["note"]["markdown"],
        "# Quay\nKeep the west ramp open."
    );
    let ambiguous = server.tool(UNCERTAIN, "pg_open", json!({}));
    let result = &ambiguous["structuredContent"];
    assert_eq!(result["status"], "choice_required");
    assert!(result["candidates"][0]["last_successful_sync_utc"].as_str().unwrap().ends_with('Z'));
    assert!(result["candidates"][1]["last_successful_sync_utc"].is_null());
    let choice_reader_write = server.tool(
        UNCERTAIN,
        "pg_write",
        write_args("choice-reader-draft", "notes/choice-draft.md", 0, "A normal draft waiting for its owner."),
    );
    assert_eq!(choice_reader_write["isError"], true);
    assert!(choice_reader_write.get("structuredContent").is_none());
    assert_eq!(server.tool(UNCERTAIN, "bind_memory", json!({}))["structuredContent"]["status"], "choice_required");
    write_config(&host, server.port, grants(Some(80)));
    assert_eq!(server.tool(UNCERTAIN, "pg_open", json!({}))["structuredContent"]["status"], "connected");
    write_config(&host, server.port, grants(None).into_iter().take(1).collect());
    let revoked =
        server.post("mcp", Some(READER), Some("2025-11-25"), json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
    assert_eq!(revoked.0, 401);
}

#[test]
fn two_independent_device_profiles_round_trip_project_and_owner_records_without_legacy_sync() {
    let host = Files::new();
    let server = Server::start(&host);
    let a = Files::new();
    let b = Files::new();
    let token_path = host.path("scratch-token");
    private_file(&token_path, OWNER.as_bytes());
    for device in [&a, &b] {
        for args in [&["init", "-q"][..], &["remote", "add", "origin", "https://github.com/fixture-account/Atlas.git"]]
        {
            assert!(device.out(Path::new("git"), args).status.success());
        }
        device.pg(&["open", "atlas", "--goal", "Survey the harbor", "--step", "Check the quay"]);
        device.pg(&[
            "sync",
            "remote",
            "connect",
            &server.url("mcp"),
            "--device-token-file",
            token_path.to_str().unwrap(),
            "--local-project",
            "atlas",
            "--user",
            "--fixture",
        ]);
    }
    // Seed an actual local project note and owner preference on A.
    a.pg(&["write", "quay", "Daily quay status is current."]);
    a.pg(&[
        "write",
        "--user",
        "--origin",
        "stated",
        "--source",
        "Synthetic owner request",
        "Prefer written harbor status updates.",
    ]);
    a.pg(&["sync", "remote", "now"]);
    b.pg(&["sync", "remote", "now"]);
    assert!(b.pg(&["read", "quay"]).contains("Daily quay status is current"));
    assert!(b.pg(&["find", "--user", "harbor status"]).contains("Prefer written harbor status updates"));
    let open = server.tool(OWNER, "pg_open", json!({"task":"Review written harbor status"}));
    assert!(open["structuredContent"]["relevant_owner_preferences"].to_string().contains("written harbor status"));
    assert_eq!(open["structuredContent"]["project_work_brief"]["goal"], "Survey the harbor");
    assert_eq!(open["structuredContent"]["project_work_brief"]["next"][0], "Check the quay");
    assert!(b.path("memory/projects/atlas/project.md").exists());
    assert!(!b.path("memory/projects/atlas/paragma-work-brief.md").exists());
    b.pg(&["write", "berth", "Berth cross-check complete."]);
    b.pg(&["sync", "remote", "now"]);
    a.pg(&["sync", "remote", "now"]);
    assert!(a.pg(&["read", "berth"]).contains("Berth cross-check complete"));
    let got = server.tool(
        OWNER,
        "pg_write",
        write_args("remote-visible", "signals.md", 0, "Keep the signal chart next to the quay."),
    );
    assert_eq!(got["structuredContent"]["status"], "written");
    b.pg(&["sync", "remote", "now"]);
    assert!(b.pg(&["read", "signals"]).contains("Keep the signal chart"));
    let sought = b.pg(&["find", "signal chart"]);
    assert!(sought.contains("signal chart"));
    assert!(!sought.contains("Prefer written harbor status updates"));

    // Both devices edit the same note from the same acknowledged edition.
    // B's local text stays intact and its UI/CLI reports the stored other edition.
    a.pg(&["write", "quay", "A: keep the west ramp clear."]);
    b.pg(&["write", "quay", "B: keep the east ramp clear."]);
    a.pg(&["sync", "remote", "now"]);
    let status = b.pg(&["sync", "remote", "now"]);
    assert!(status.contains("conflict"), "{status}");
    assert!(b.pg(&["read", "quay"]).contains("B: keep the east ramp clear"));
    let copies = b.path("memory/git/remote/conflicts/project");
    let retained = fs::read_dir(&copies)
        .unwrap()
        .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(retained.len(), 1);
    assert!(retained[0].contains("A: keep the west ramp clear"));
    b.pg(&["sync", "remote", "now"]);
    assert_eq!(fs::read_dir(&copies).unwrap().count(), 1);
    let current = server.tool(OWNER, "pg_read", json!({"path":"quay.md"}));
    assert!(current["structuredContent"]["note"]["markdown"].as_str().unwrap().contains("A: keep the west ramp clear"));

    b.pg(&["sync", "remote", "disconnect", "--user"]);
    let status = b.pg(&["sync", "remote"]);
    assert!(status.contains("Project atlas") && !status.contains("User:"), "{status}");
    assert!(b.pg(&["find", "--user", "harbor status"]).contains("Prefer written harbor status updates"));
    b.pg(&[
        "sync",
        "remote",
        "connect",
        &server.url("mcp"),
        "--device-token-file",
        token_path.to_str().unwrap(),
        "--user",
        "--fixture",
    ]);
    assert!(b.pg(&["sync", "remote"]).contains("Project atlas"));
    b.pg(&["sync", "remote", "disconnect", "--local-project"]);
    let status = b.pg(&["sync", "remote"]);
    assert!(status.contains("User:") && !status.contains("Project atlas"), "{status}");
    assert!(b.pg(&["read", "quay"]).contains("B: keep the east ramp clear"));
}

#[test]
fn receive_only_replica_accepts_project_notes_without_uploading_its_local_drafts() {
    let host = Files::new();
    let service = Server::start(&host);
    let project = candidate(80, "Warehouse", "fixture-account/Atlas-memory", Some(50));
    let mut config = grants(None);
    config[1] = client(READER, "reader", binding(false, true, json!([project]), None), Value::Null);
    write_config(&host, service.port, config);
    let local = Files::new();
    let token = local.path("read-replica-token");
    private_file(&token, READER.as_bytes());
    for args in [&["init", "-q"][..], &["remote", "add", "origin", "https://github.com/fixture-account/Atlas.git"]] {
        assert!(local.out(Path::new("git"), args).status.success());
    }
    local.pg(&["open", "atlas", "--goal", "Survey the harbor"]);
    local.pg(&["write", "local-draft", "Ordinary work kept on this device."]);
    local.pg(&[
        "sync",
        "remote",
        "connect",
        &service.url("mcp"),
        "--device-token-file",
        token.to_str().unwrap(),
        "--local-project",
        "atlas",
        "--fixture",
    ]);
    let posted =
        service.tool(OWNER, "pg_write", write_args("readonly-one", "delivery.md", 0, "Ordinary approved delivery."));
    assert_eq!(posted["structuredContent"]["status"], "written");
    let report = local.pg(&["sync", "remote", "now"]);
    assert!(report.contains("Last successful sync:") && !report.contains("unavailable"), "{report}");
    assert!(local.pg(&["read", "delivery"]).contains("Ordinary approved delivery"));
    assert!(local.pg(&["read", "local-draft"]).contains("Ordinary work kept on this device"));
    let head = service.post("replica", Some(READER), None, json!({"action":"head"})).1;
    assert_eq!(head["receive"], true);
    assert_eq!(head["upload"], false);
    assert_eq!(head["revision"], 1);
}

#[test]
fn owner_label_spelling_does_not_echo_and_later_owner_edits_still_sync() {
    let host = Files::new();
    let service = Server::start(&host);
    let a = Files::new();
    let b = Files::new();
    let token = host.path("owner-device-token");
    private_file(&token, OWNER.as_bytes());
    for (device, category, tag) in [(&a, "Shipping", "Updates"), (&b, "shipping", "updates")] {
        device.pg(&["personal", "category", "add", category]);
        device.pg(&["personal", "tag", "add", tag]);
        device.pg(&[
            "sync",
            "remote",
            "connect",
            &service.url("mcp"),
            "--device-token-file",
            token.to_str().unwrap(),
            "--user",
            "--fixture",
        ]);
    }
    let revision = || {
        service.post("replica", Some(OWNER), None, json!({"action":"head","user":true})).1["revision"].as_i64().unwrap()
    };
    a.pg(&[
        "personal",
        "add",
        "Prefer written shipping updates.",
        "--origin",
        "stated",
        "--source",
        "Synthetic owner request",
        "--category",
        "Shipping",
        "--tag",
        "Updates",
    ]);
    for device in [&a, &b, &a, &b] {
        let status = device.pg(&["sync", "remote", "now"]);
        assert!(!status.contains("conflict"), "{status}");
    }
    assert_eq!(revision(), 1, "local display normalization must not upload another revision");
    assert!(a.pg(&["read", "--user", "p1"]).contains("category: Shipping · tags: Updates"));
    assert!(b.pg(&["read", "--user", "p1"]).contains("category: shipping · tags: updates"));

    b.pg(&["personal", "edit", "p1", "Prefer short written shipping updates."]);
    b.pg(&["sync", "remote", "now"]);
    assert_eq!(revision(), 2, "one real edit must produce exactly one revision");
    // Editing directly after an acknowledged upload must not look like a
    // conflict when that device subsequently sees its own previous upload.
    b.pg(&["personal", "edit", "p1", "Prefer one short written shipping update each day."]);
    for device in [&b, &a, &b, &a] {
        let status = device.pg(&["sync", "remote", "now"]);
        assert!(!status.contains("conflict"), "{status}");
    }
    assert_eq!(revision(), 3, "the next real edit must also produce exactly one revision");
    let current = a.pg(&["read", "--user", "p1"]);
    assert!(current.contains("Prefer one short written shipping update each day."));
    assert!(current.contains("category: Shipping · tags: Updates"));
}

#[test]
fn matching_project_note_spellings_keep_both_devices_stable_and_conflicts_scoped() {
    let host = Files::new();
    let service = Server::start(&host);
    let a = Files::new();
    let b = Files::new();
    let token = host.path("project-device-token");
    private_file(&token, OWNER.as_bytes());
    for device in [&a, &b] {
        for args in [&["init", "-q"][..], &["remote", "add", "origin", "https://github.com/fixture-account/Atlas.git"]]
        {
            assert!(device.out(Path::new("git"), args).status.success());
        }
        device.pg(&["open", "atlas", "--goal", "Survey the harbor"]);
        device.pg(&[
            "sync",
            "remote",
            "connect",
            &service.url("mcp"),
            "--device-token-file",
            token.to_str().unwrap(),
            "--local-project",
            "atlas",
            "--fixture",
        ]);
    }
    let upper = a.path("memory/projects/atlas/Notes/Quay.md");
    let lower = b.path("memory/projects/atlas/notes/quay.md");
    let write = |path: &Path, text: &str| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write(&upper, "The quay inventory is current.");
    write(&lower, "The quay inventory is current.");
    a.pg(&["sync", "remote", "now"]);
    let shared = |path: &str| service.tool(OWNER, "pg_read", json!({"path":path}))["structuredContent"]["note"].clone();
    let first = shared("notes/quay.md");
    assert_eq!(first["path"], "Notes/Quay.md");

    assert!(!b.pg(&["sync", "remote", "now"]).contains("conflict"));
    assert_eq!(shared("notes/quay.md")["revision"], first["revision"]);
    write(&lower, "The quay inventory now includes the lantern.");
    b.pg(&["sync", "remote", "now"]);
    a.pg(&["sync", "remote", "now"]);
    assert_eq!(fs::read_to_string(&upper).unwrap(), "The quay inventory now includes the lantern.");
    let directories = |profile: &Files| {
        fs::read_dir(profile.path("memory/projects/atlas"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.eq_ignore_ascii_case("notes"))
            .collect::<Vec<_>>()
    };
    assert_eq!(directories(&a), ["Notes"]);
    assert_eq!(directories(&b), ["notes"]);
    let second = shared("notes/quay.md");
    assert_eq!(second["path"], "Notes/Quay.md");
    assert_eq!(second["revision"].as_i64().unwrap(), first["revision"].as_i64().unwrap() + 1);

    // Two genuine later edits retain both editions without blocking another note.
    write(&upper, "Stock lanterns on the west ramp.");
    write(&lower, "Stock lanterns on the east ramp.");
    b.pg(&["write", "weather", "Ordinary weather summary."]);
    a.pg(&["sync", "remote", "now"]);
    let report = b.pg(&["sync", "remote", "now"]);
    assert!(report.contains("1 conflicts retained"), "{report}");
    assert_eq!(fs::read_to_string(&lower).unwrap(), "Stock lanterns on the east ramp.");
    assert_eq!(shared("notes/quay.md")["markdown"], "Stock lanterns on the west ramp.");
    assert!(shared("weather.md")["markdown"].as_str().unwrap().contains("Ordinary weather summary."));
}

#[test]
fn resolved_project_aliases_catch_up_without_overwriting_a_divergent_survivor() {
    let host = Files::new();
    let service = Server::start(&host);
    let project = candidate(80, "Warehouse", "fixture-account/Atlas-memory", Some(50));
    let mut config = grants(None);
    config[1] = client(READER, "reader", binding(false, true, json!([project]), None), Value::Null);
    write_config(&host, service.port, config);
    let local = Files::new();
    let token = local.path("read-replica-token");
    private_file(&token, READER.as_bytes());
    for args in [&["init", "-q"][..], &["remote", "add", "origin", "https://github.com/fixture-account/Atlas.git"]] {
        assert!(local.out(Path::new("git"), args).status.success());
    }
    local.pg(&["open", "atlas", "--goal", "Survey the harbor"]);
    local.pg(&[
        "sync",
        "remote",
        "connect",
        &service.url("mcp"),
        "--device-token-file",
        token.to_str().unwrap(),
        "--local-project",
        "atlas",
        "--fixture",
    ]);
    let publish = |operation, path, expected, text| {
        let result = service.tool(OWNER, "pg_write", write_args(operation, path, expected, text));
        assert_eq!(result["structuredContent"]["status"], "written", "{result}");
        result["structuredContent"]["revision"].as_i64().unwrap()
    };
    let initial_quay = publish("quay-origin", "Notes/Quay.md", 0, "The earlier quay inventory.");
    let initial_ramp = publish("ramp-origin", "Notes/Ramp.md", 0, "The earlier ramp status.");
    local.pg(&["sync", "remote", "now"]);
    let notes = local.path("memory/projects/atlas/Notes");
    let quay = notes.join("Quay.md");
    let ramp = notes.join("Ramp.md");
    assert_eq!(fs::read_to_string(&quay).unwrap(), "The earlier quay inventory.");
    assert_eq!(fs::read_to_string(&ramp).unwrap(), "The earlier ramp status.");

    // Use width aliases if this filesystem cannot represent two cased
    // spellings separately. Both are ordinary valid portable note names.
    let duplicate = |lower, wide| {
        let candidate = notes.join(lower);
        if candidate.exists() { notes.join(wide) } else { candidate }
    };
    let spare_quay = duplicate("quay.md", "Ｑuay.md");
    let spare_ramp = duplicate("ramp.md", "Ｒamp.md");
    assert!(!spare_quay.exists() && !spare_ramp.exists(), "fixture needs distinct ordinary files");
    fs::write(&spare_quay, "Separate quay scratch notes.").unwrap();
    fs::write(&spare_ramp, "Separate ramp scratch notes.").unwrap();
    let mid_quay = publish("quay-pending", "Notes/Quay.md", initial_quay, "The pending quay inventory.");
    let current_ramp = publish("ramp-pending", "Notes/Ramp.md", initial_ramp, "The pending ramp status.");
    publish("weather-while-parked", "weather.md", 0, "Ordinary weather update while aliases wait.");
    let waiting = local.pg(&["sync", "remote", "now"]);
    assert!(waiting.contains("2 incoming Project notes are waiting"), "{waiting}");
    assert!(local.pg(&["read", "weather"]).contains("weather update while aliases wait"));
    assert_eq!(fs::read_to_string(&quay).unwrap(), "The earlier quay inventory.");

    // A newer provider edition and an independently edited local survivor
    // must not be mistaken for the parked edition or overwritten.
    let current_quay = publish("quay-current", "Notes/Quay.md", mid_quay, "The current quay inventory.");
    let newer_parked = local.pg(&["sync", "remote", "now"]);
    assert!(newer_parked.contains("2 incoming Project notes are waiting"), "{newer_parked}");
    fs::write(&ramp, "My later ramp draft.").unwrap();
    fs::rename(&spare_quay, local.path("saved-quay-scratch.md")).unwrap();
    fs::rename(&spare_ramp, local.path("saved-ramp-scratch.md")).unwrap();
    let resumed = local.pg(&["sync", "remote", "now"]);
    assert!(!resumed.contains("incoming Project notes are waiting"), "{resumed}");
    assert!(resumed.contains("1 Project notes still differ"), "{resumed}");
    assert_eq!(fs::read_to_string(&quay).unwrap(), "The current quay inventory.");
    assert_eq!(fs::read_to_string(&ramp).unwrap(), "My later ramp draft.");
    assert_eq!(fs::read_to_string(local.path("saved-ramp-scratch.md")).unwrap(), "Separate ramp scratch notes.");
    let conflicts = local.path("memory/git/remote/conflicts/project");
    let parked = fs::read_dir(conflicts)
        .unwrap()
        .map(|entry| serde_json::from_slice::<Value>(&fs::read(entry.unwrap().path()).unwrap()).unwrap())
        .collect::<Vec<_>>();
    assert!(parked.iter().any(|r| r["path"] == "Notes/Ramp.md" && r["revision"] == current_ramp));
    assert!(parked.iter().any(|r| r["path"] == "Notes/Quay.md" && r["revision"] == mid_quay));

    assert_eq!(service.post("replica", Some(READER), None, json!({"action":"head"})).1["revision"], current_quay);
    // A deliberate manual reconciliation is scoped to this note. The
    // receive-only device rejoins only by exact equality, without a put.
    fs::copy(&ramp, local.path("saved-ramp-draft.md")).unwrap();
    fs::write(&ramp, "The pending ramp status.").unwrap();
    let rejoined = local.pg(&["sync", "remote", "now"]);
    assert!(!rejoined.contains("still differ"), "{rejoined}");
    assert_eq!(service.post("replica", Some(READER), None, json!({"action":"head"})).1["revision"], current_quay);
    publish("ramp-after-rejoin", "Notes/Ramp.md", current_ramp, "Next ramp status after reconciliation.");
    local.pg(&["sync", "remote", "now"]);
    assert_eq!(fs::read_to_string(&ramp).unwrap(), "Next ramp status after reconciliation.");
}
