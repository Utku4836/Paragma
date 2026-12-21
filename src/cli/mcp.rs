//! pg mcp: Paragma as an MCP server, over stdio (JSON-RPC, one message a
//! line). A thin layer: its tools run pg's own commands, so they say exactly
//! what pg says; its instructions, which a client puts in the agent's
//! context when the conversation starts, carry the brief of the project
//! linked to the folder, so clients without hooks get it too.
//!
//! ```text
//! claude mcp add paragma -- pg mcp        (Claude Code; other clients alike)
//! ```

use super::Context;
use crate::remote::file_exchange::{self, Grant as FileGrant, Selection as FileSelection, View as FileView};
use anyhow::Result;
use serde_json::{Value, json};
use std::io::{BufRead, Write};

mod file_edit;
mod protocol;

#[derive(clap::Args)]
pub struct Args {
    /// The app that starts it (pg setup writes it): with Paragma's hooks in
    /// that app, the brief comes from them and is not said again
    #[arg(long)]
    client: Option<String>,
    /// Permit a specific file representation on the typed local Project file tool; repeat to add another.
    #[arg(long = "file-access", value_enum, requires = "file_ref", conflicts_with = "remote_config")]
    file_access: Vec<FileView>,
    /// Exact stable managed file reference for the local Project file tool (requires -p and --file-access).
    #[arg(long, requires = "file_access", conflicts_with = "remote_config")]
    file_ref: Vec<String>,
    /// Explicit origin-only permission, e.g. annotate=file:n1:<id>. Repeat for each operation and reference.
    #[arg(long, value_name = "OPERATION=REFERENCE", conflicts_with = "remote_config")]
    file_mutation: Vec<String>,
    /// Serve opt-in scoped remote memory on the configured loopback HTTP endpoint.
    /// Hosted deployments require a TLS reverse proxy and explicit identity configuration.
    #[arg(long, value_name = "CONFIG", conflicts_with = "client")]
    pub remote_config: Option<std::path::PathBuf>,
    /// Prepare a verified private repository listed in the service grants.
    /// Creates only the dedicated memory branch and never changes the default branch.
    #[arg(long, value_name = "REPOSITORY_ID", requires = "remote_config", conflicts_with = "owner_setup")]
    pub remote_initialize: Option<u64>,
    /// Sign in to GitHub and explicitly choose the verified destination for this client.
    #[arg(long, value_name = "CLIENT_ID", requires = "remote_config")]
    pub owner_setup: Option<String>,
    /// Choose the independently granted User scope rather than Project.
    #[arg(long, requires = "owner_setup")]
    pub owner_user: bool,
}

impl Args {
    pub(super) fn local_file_edits(&self) -> bool {
        !self.file_mutation.is_empty()
    }
}

/// The protocol versions this server speaks, newest first.
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub fn run(cx: &Context, a: Args, explicit_project: bool) -> Result<()> {
    let hooked = a.client.as_deref().is_some_and(|c| crate::agents::mcp::hooks_give_the_brief(c, &cx.cwd));
    // A flag pins even a project that happens to match the initial link.
    // An environment override is already inherited by every child.
    let pinned = cx.project.as_ref().filter(|_| explicit_project);
    let file_grant = std::sync::Arc::new(FileGrant::local(&a.file_access, a.file_ref)?);
    let edit_grant = std::sync::Arc::new(file_edit::Grants::parse(a.file_mutation)?);
    anyhow::ensure!(
        !(file_grant.active() || edit_grant.active()) || pinned.is_some(),
        "start the local file tool with -p <project> to pin its scope"
    );
    const MAX_CALLS: usize = 32;
    let stdin = std::io::stdin();
    let out = std::sync::Arc::new(std::sync::Mutex::new(std::io::stdout()));
    let say = |out: &std::sync::Mutex<std::io::Stdout>, r: &Value| -> std::io::Result<()> {
        let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
        writeln!(o, "{r}")?;
        o.flush()
    };
    // tool calls run side by side: an app that sends several at once gets
    // each answer as soon as it is ready (pg's commands are safe together)
    let mut running = Vec::new();
    let mut upkeep = None;
    let mut legacy = false;
    // bytes, not lines of text: a message that is not UTF-8 is answered as
    // an error, the server goes on
    for line in stdin.lock().split(b'\n') {
        let line = String::from_utf8_lossy(&line?).into_owned();
        if line.trim().is_empty() {
            continue;
        }
        let msg = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => msg,
            Err(e) => {
                say(&out, &error(Value::Null, -32700, &format!("not JSON: {e}")))?;
                continue;
            }
        };
        if let Some(e) = protocol::version_error(&msg) {
            say(&out, &e)?;
            continue;
        }
        if !hooked
            && !edit_grant.active()
            && upkeep.is_none()
            && matches!(msg["method"].as_str(), Some("initialize" | "server/discover" | "tools/call"))
        {
            // Dropping the sender on EOF also wakes a sleeping worker.
            let (stop, rx) = std::sync::mpsc::channel::<()>();
            let flag = pinned.map(|p| p.name.clone());
            std::thread::spawn(move || {
                let period = std::time::Duration::from_secs(crate::decide::EVERY as u64);
                while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = rx.recv_timeout(period) {
                    let Ok(current) = super::context(flag.as_deref(), 0) else { continue };
                    let Some(project) = current.project else { continue };
                    let home = current.home;
                    let settings = crate::decide::settings::Settings::load(&home);
                    if settings.mode != crate::decide::settings::Mode::Off
                        && !settings.projects_off.contains(&project.name)
                    {
                        crate::decide::start(&home, &project);
                    }
                }
            });
            upkeep = Some(stop);
        }
        if msg["method"] == "initialize" {
            legacy = matches!(msg["params"]["protocolVersion"].as_str(), Some("2024-11-05" | "2025-03-26"));
        }
        let modern = protocol::modern(&msg);
        if msg["method"] == "tools/call"
            && let Some(id) = msg.get("id").cloned()
        {
            let (out, cwd) = (out.clone(), cx.cwd.clone());
            let mut params = msg["params"].clone();
            let catalog = params["name"] == "pg_file_list";
            let is_edit = params["name"] == file_edit::STAT || params["name"] == file_edit::EDIT;
            let is_file = params["name"] == "pg_file_read" || catalog || is_edit;
            if let Some(project) = pinned
                && !is_file
                && params["arguments"]["project"].is_null()
                && (params["arguments"].is_object() || params["arguments"].is_null())
                && !(params["name"] == "pg"
                    && list(&params["arguments"], "args")
                        .iter()
                        .any(|s| matches!(super::batch::global(s), Some(("project", _)))))
                && !(params["name"] == "pg_open" && params["arguments"]["name"].is_string())
            {
                params["arguments"]["project"] = json!(project.name);
            }
            running.retain(|t: &std::thread::JoinHandle<()>| !t.is_finished());
            // Never block input on a waiting stage. Its predecessor may be
            // the next request on this very connection.
            if running.len() >= MAX_CALLS {
                say(&out, &error(id, -32000, "Too many active tool calls. Retry shortly."))?;
                continue;
            }
            let file = if is_file { pinned.map(|p| (p.clone(), file_grant.clone())) } else { None };
            let edit = edit_grant.clone();
            running.push(std::thread::spawn(move || {
                let result = if is_edit {
                    let result=match file {
                       Some((project,_)) if edit.active()=>file_edit::call(&project,&edit,params["name"].as_str().unwrap_or_default(),&params["arguments"]),
                       _=>Err(anyhow::anyhow!("local file mutation not enabled")),
                    };
                    match result {
                       Ok(payload)=>ok(id,json!({"content":[{"type":"text","text":payload.to_string()}],"structuredContent":payload,"isError":false})),
                       Err(e)=>ok(id,json!({"content":[{"type":"text","text":e.to_string()}],"isError":true})),
                    }
                } else if is_file {
                    match file {
                        Some((_, grant)) if catalog && grant.active() && serde_json::from_value::<file_exchange::CatalogSelection>(params["arguments"].clone()).is_ok() => {
                            let payload=grant.catalog();
                            ok(id,json!({"content":[{"type":"text","text":payload.to_string()}],"structuredContent":payload,"isError":false}))
                        },
                        Some((project, grant)) if !catalog => local_file(&project, &grant, id, &params["arguments"]),
                        _ => error(id, -32602, "File access is not enabled for this project and request"),
                    }
                } else {
                    call(&cwd, id, &params)
                };
                let _ = say(&out, &protocol::format(result, "tools/call", modern, legacy));
            }));
            continue;
        }
        // A child pg_open can link this folder while the server is running.
        let current;
        let cx = if pinned.is_none()
            && matches!(msg["method"].as_str(), Some("prompts/list" | "prompts/get" | "initialize"))
        {
            current = super::context(None, cx.budget)?;
            &current
        } else {
            cx
        };
        if let Some(mut r) = answer(cx, &msg, hooked, edit_grant.active()) {
            if let (Some(result), Some(method)) = (r.get_mut("result"), msg["method"].as_str()) {
                if matches!(method, "initialize" | "server/discover") {
                    result["capabilities"]["experimental"]["paragma/files"] =
                        file_exchange::capabilities(&file_grant.views(), false);
                    if edit_grant.active() {
                        result["capabilities"]["experimental"]["paragma/files"]["mutation"] = edit_grant.capabilities();
                    }
                } else if method == "tools/list"
                    && let Some(tools) = result["tools"].as_array_mut()
                {
                    if file_grant.active() {
                        tools.push(file_exchange::catalog_schema());
                        tools.push(json!({"name":"pg_file_read","description":"Read an explicitly granted representation of one managed file in the pinned project.",
                        "annotations":{"readOnlyHint":true,"openWorldHint":false},"inputSchema":file_exchange::selection_schema(&file_grant.views())}));
                    }
                    if edit_grant.active() {
                        tools.extend(file_edit::tools());
                    }
                }
            }
            say(&out, &protocol::format(r, msg["method"].as_str().unwrap_or(""), modern, legacy))?;
        }
    }
    drop(upkeep);
    // the input closed: the calls still running answer first
    for t in running {
        let _ = t.join();
    }
    Ok(())
}

fn local_file(project: &crate::project::Project, grant: &FileGrant, id: Value, args: &Value) -> Value {
    let selected = serde_json::from_value::<FileSelection>(args.clone())
        .ok()
        .filter(|s| grant.allows(&s.reference, s.representation));
    if let Some(s) = selected
        && let Ok(data) = file_exchange::from_local(project, &s)
    {
        let payload = json!({"scope":"project","reference":s.reference,"data":data});
        return ok(
            id,
            json!({"content":[{"type":"text","text":payload.to_string()}],"structuredContent":payload,"isError":false}),
        );
    }
    ok(
        id,
        json!({"content":[{"type":"text","text":"The requested file view is unavailable in this project."}],"isError":true}),
    )
}

/// The answer to one tool call: the pg command it stands for, run in `cwd`.
fn call(cwd: &std::path::Path, id: Value, params: &Value) -> Value {
    let name = params["name"].as_str().unwrap_or("");
    if !valid_order(&params["arguments"]) {
        return error(id, -32602, "order must be [group:]step[/count] starting at 1");
    }
    if name == "pg_batch" {
        return match batch_commands(&params["arguments"]) {
            Ok(commands) => {
                if commands.iter().any(|member| super::remote_admin_args(member)) {
                    return error(
                        id,
                        -32602,
                        "Access configuration and unrestricted project graphs are local owner operations, not a project MCP tool",
                    );
                }
                if commands.iter().any(|member| super::owner_file_args(member)) {
                    return error(id, -32602, "Managed-file access requires separately granted typed MCP tools");
                }
                if commands.iter().any(|member| super::private_user_args(member)) {
                    return error(id, -32602, "User is available through the local CLI, not project MCP");
                }
                if let Some(order) = s(&params["arguments"], "order") {
                    let mut argv = vec!["--order".into(), order];
                    if let Some(project) = s(&params["arguments"], "project") {
                        argv.extend(["--project".into(), project]);
                    }
                    argv.extend(["batch".into(), json!(commands).to_string()]);
                    let (code, text) = pg(cwd, &argv);
                    return ok(id, json!({"content":[{"type":"text","text":text}],"isError":code != 0}));
                }
                let done = super::batch::run_all(cwd, &commands);
                let failed = super::batch::any_failed(&commands, &done);
                let text = super::batch::report(&commands, &done);
                ok(id, json!({ "content": [{ "type": "text", "text": text.trim_end() }], "isError": failed }))
            }
            Err(e) => error(id, -32602, &e),
        };
    }
    match command(name, &params["arguments"]) {
        Some(mut argv) => {
            if super::remote_admin_args(&argv) {
                return error(
                    id,
                    -32602,
                    "Access configuration and unrestricted project graphs are local owner operations, not a project MCP tool",
                );
            }
            if super::private_user_args(&argv) {
                return error(id, -32602, "User is available through the local CLI, not project MCP");
            }
            if name == "pg_find" {
                argv.push("--mcp-result".into());
            }
            let (code, text) = pg(cwd, &argv);
            let failed = super::batch::failed(&argv, code);
            if name == "pg_find" && !failed {
                let result = serde_json::from_str::<Value>(&text).ok();
                let message = result.as_ref().and_then(|r| r["text"].as_str()).unwrap_or(&text);
                let records =
                    result.as_ref().and_then(|r| r["matches"].as_array()).map(Vec::as_slice).unwrap_or_default();
                return ok(
                    id,
                    json!({"content":[{"type":"text","text":message}],"structuredContent":{"matches":records},"isError":false}),
                );
            }
            ok(id, json!({ "content": [{ "type": "text", "text": text }], "isError": failed }))
        }
        None => error(id, -32602, &format!("no tool {name:?}, or its arguments are missing")),
    }
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// The reply to one message; None for a notification. `hooked`: the app's
/// hooks give the brief.
fn answer(cx: &Context, msg: &Value, hooked: bool, local_edits: bool) -> Option<Value> {
    let id = msg.get("id").cloned()?; // a notification (no id) gets no reply
    let method = msg["method"].as_str().unwrap_or("");
    Some(match method {
        "initialize" => {
            let asked = msg["params"]["protocolVersion"].as_str().unwrap_or(VERSIONS[0]);
            let version = if VERSIONS.contains(&asked) { asked } else { VERSIONS[0] };
            ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": protocol::capabilities(),
                    "serverInfo": protocol::info(),
                    "instructions": if local_edits { format!("{}\nUse expected state and the exact pinned Project for local file edits.",crate::skills::CORE) } else {instructions(cx,hooked)},
                }),
            )
        }
        "server/discover" => ok(
            id,
            json!({"supportedVersions":[protocol::CURRENT],
            "capabilities":protocol::capabilities(),"_meta":{"io.modelcontextprotocol/serverInfo":protocol::info()},
            "instructions":crate::skills::CORE}),
        ),
        "ping" => ok(id, json!({})),
        "tools/list" => ok(id, json!({ "tools": protocol::listed_tools(cx) })),
        "prompts/list" | "prompts/get" => protocol::prompts(cx, id, msg),
        "tools/call" => call(&cx.cwd, id, &msg["params"]),
        _ => error(id, -32601, &format!("no method {method:?}")),
    })
}

/// How to use Paragma, and the brief of the project linked to the folder
/// (unless the app's hooks give it: the agent would read it twice).
fn instructions(cx: &Context, hooked: bool) -> String {
    let core = crate::skills::CORE;
    let tools = "Use pg_<command> or pg with args. All accept project, budget (tokens, default 1200) and order. \
                 pg_batch runs independent reads together. Prompts are the selected project's skills. \
                 User notes and commands are local CLI only, never available in project MCP.";
    let brief = match &cx.project {
        Some(_) if hooked => "\n\nParagma's hooks give this conversation the project's brief at its start.".to_string(),
        Some(project) => {
            let (code, text) = pg(&cx.cwd, &["--project".into(), project.name.clone(), "open".into()]);
            if code == 0 { format!("\n\nThe brief of this folder's project (pg open):\n{text}") } else { String::new() }
        }
        None => "\n\nNo project is linked to this folder: pg_open with a name starts or continues one.".to_string(),
    };
    format!("{core}\n{tools}{brief}")
}

/// Runs pg itself with these arguments, in the folder the server was
/// started in: its exit code and what it printed.
fn pg(cwd: &std::path::Path, argv: &[String]) -> (i32, String) {
    super::batch::pg_for_project_mcp(cwd, argv)
}

fn valid_order(args: &Value) -> bool {
    args.get("order").is_none() || s(args, "order").is_some_and(|v| v.parse::<super::order::Order>().is_ok())
}

fn s(v: &Value, key: &str) -> Option<String> {
    match &v[key] {
        Value::String(x) if !x.is_empty() => Some(x.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn list(v: &Value, key: &str) -> Vec<String> {
    match &v[key] {
        Value::Array(a) => a
            .iter()
            .filter_map(|x| match x {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .collect(),
        Value::String(x) if !x.is_empty() => vec![x.clone()],
        _ => Vec::new(),
    }
}

/// A tool call as pg's arguments; None when it cannot be one. Every tool
/// takes `project` (another project than the folder's) and `budget` (most
/// tokens of output), as -p and --budget.
pub fn command(name: &str, a: &Value) -> Option<Vec<String>> {
    let mut v: Vec<String> = Vec::new();
    let flag = |v: &mut Vec<String>, f: &str, x: Option<String>| {
        if let Some(x) = x {
            v.push(f.to_string());
            v.push(x);
        }
    };
    let numbers = |key: &str| -> Option<String> {
        let l = list(a, key);
        (!l.is_empty()).then(|| l.join(","))
    };
    match name {
        "pg_open" => {
            v.push("open".into());
            v.extend(s(a, "name"));
            flag(&mut v, "--goal", s(a, "goal"));
            for st in list(a, "steps") {
                flag(&mut v, "--step", Some(st));
            }
            for d in list(a, "decisions") {
                flag(&mut v, "--decision", Some(d));
            }
        }
        "pg_find" => {
            v.push("find".into());
            v.push(s(a, "query")?);
            if a["all"].as_bool() == Some(true) {
                v.push("--all".into());
            }
            flag(&mut v, "--in", s(a, "in"));
        }
        "pg_read" => {
            if a["graph"].as_bool() == Some(true) {
                let target = a["target"].as_str()?;
                v.extend(["link".into(), "--records-only".into(), format!("--graph={target}")]);
            } else {
                v.push("read".into());
                v.push(s(a, "target")?);
            }
        }
        "pg_write" => {
            v.push("write".into());
            if let Some(r) = s(a, "rule") {
                flag(&mut v, "--rule", Some(r));
            } else if let Some(d) = s(a, "decision") {
                flag(&mut v, "--decision", Some(d));
                flag(&mut v, "--why", s(a, "why"));
            } else if let Some(e) = s(a, "error") {
                flag(&mut v, "--error", Some(e));
                flag(&mut v, "--cause", s(a, "cause"));
                flag(&mut v, "--fix", s(a, "fix"));
            } else if let Some(c) = s(a, "confirm") {
                flag(&mut v, "--confirm", Some(c));
            } else if let Some(x) = s(a, "tell") {
                flag(&mut v, "--tell", Some(x));
            } else if let Some(q) = s(a, "ask") {
                flag(&mut v, "--ask", Some(q));
            } else if !a["answers"].is_null() {
                flag(&mut v, "--answers", Some(a["answers"].to_string()));
            } else if let Some(q) = s(a, "question") {
                flag(&mut v, "--answer", Some(q));
                v.push(s(a, "answer")?);
            } else {
                v.push(s(a, "path")?);
                v.push(s(a, "text")?);
                if a["append"].as_bool() == Some(true) {
                    v.push("--append".into());
                }
            }
        }
        "pg_run" => {
            v.push("run".into());
            flag(&mut v, "--report", s(a, "report"));
            v.push("--".into());
            v.push(s(a, "command")?);
        }
        "pg_steps" => {
            v.push("steps".into());
            flag(&mut v, "--branch", s(a, "branch"));
            flag(&mut v, "--take", s(a, "take"));
            for (key, f) in [("drop", "--drop"), ("defer", "--defer"), ("resume", "--resume"), ("reopen", "--reopen")] {
                flag(&mut v, f, numbers(key));
            }
            if let Some(n) = s(a, "edit") {
                flag(&mut v, "--edit", Some(n));
                v.push(s(a, "text")?);
            }
            if a["all"].as_bool() == Some(true) {
                v.push("--all".into());
            }
        }
        "pg_finish" => {
            v.push("finish".into());
            v.push(s(a, "summary")?);
            flag(&mut v, "--done", numbers("done"));
            if a["check"].as_bool() == Some(true) {
                v.push("--check".into());
            }
            for l in list(a, "left") {
                flag(&mut v, "--left", Some(l));
            }
        }
        // the tools of before 0.6, for a client that still has their names:
        // what took their place
        "pg_tell" => {
            v.push("write".into());
            flag(&mut v, "--tell", Some(s(a, "text")?));
        }
        "pg_ask" => match s(a, "question") {
            Some(q) => {
                v.push("write".into());
                flag(&mut v, "--ask", Some(q));
            }
            None => v.push("steps".into()),
        },
        "pg_answer" => {
            v.push("write".into());
            match &a["answers"] {
                Value::Null => {
                    flag(&mut v, "--answer", Some(s(a, "question")?));
                    v.push(s(a, "answer")?);
                }
                many => flag(&mut v, "--answers", Some(many.to_string())),
            }
        }
        "pg_ripple" => match s(a, "target") {
            Some(t) => {
                v.push("read".into());
                v.push(t);
            }
            None => {
                v.push("ls".into());
                v.push("--changed".into());
            }
        },
        "pg_tree" => {
            v.push("ls".into());
            v.push("--code".into());
            v.extend(s(a, "path"));
        }
        "pg_ls" => {
            v.push("ls".into());
            v.extend(s(a, "path"));
            for (key, f) in [("code", "--code"), ("changed", "--changed"), ("todo", "--todo"), ("due", "--due")] {
                if a[key].as_bool() == Some(true) {
                    v.push(f.into());
                }
            }
        }
        "pg_undo" => {
            v.push("undo".into());
            v.extend(s(a, "which"));
        }
        "pg" => {
            v = list(a, "args");
            // the server is not started again from inside itself
            if super::batch::command_args(&v).first().is_none_or(|c| matches!(c.as_str(), "mcp" | "hook" | "personal"))
            {
                return None;
            }
        }
        _ => return None,
    }
    // -p and --budget first: after `run --` they would be the command's
    let mut out = Vec::new();
    flag(&mut out, "--project", s(a, "project"));
    flag(&mut out, "--budget", s(a, "budget"));
    flag(&mut out, "--order", s(a, "order"));
    out.append(&mut v);
    Some(out)
}

/// pg_batch's calls as pg commands: each a tool call ({"tool": "pg_find",
/// "arguments": {...}}) or pg's arguments as a list. The batch's own
/// project and budget go to a call that names none.
pub fn batch_commands(a: &Value) -> Result<Vec<Vec<String>>, String> {
    let Some(calls) = a["calls"].as_array().filter(|c| !c.is_empty()) else {
        return Err("give calls: [{\"tool\": \"pg_find\", \"arguments\": {\"query\": \"...\"}}, ...]".into());
    };
    if calls.len() > super::batch::MOST {
        return Err(format!("{} calls; at most {} in one batch", calls.len(), super::batch::MOST));
    }
    let mut out = Vec::new();
    for (i, c) in calls.iter().enumerate() {
        let (tool, mut args) = match c {
            Value::Array(_) => ("pg".to_string(), json!({ "args": c })),
            _ => (
                c["tool"].as_str().or(c["name"].as_str()).unwrap_or("").to_string(),
                if c["arguments"].is_object() { c["arguments"].clone() } else { json!({}) },
            ),
        };
        if tool == "pg_batch" {
            return Err(format!("call {}: a batch inside a batch", i + 1));
        }
        if !valid_order(&args) {
            return Err(format!("call {}: invalid order", i + 1));
        }
        for key in ["project", "budget"] {
            if args.get(key).is_none() && !a[key].is_null() {
                args[key] = a[key].clone();
            }
        }
        match command(&tool, &args) {
            Some(argv)
                if !matches!(
                    super::batch::command_args(&argv).first().map(String::as_str),
                    Some("batch" | "sleep")
                ) =>
            {
                out.push(argv)
            }
            _ => return Err(format!("call {}: no tool {tool:?}, or its arguments are missing", i + 1)),
        }
    }
    Ok(out)
}

/// The tools, each with what its arguments are.
fn tools() -> Value {
    let text = json!({"type":"string"});
    let flag = json!({"type":"boolean"});
    let texts = json!({"type":"array","items":text});
    let steps = json!({"type":"array","items":{"type":"integer"}});
    let tool = |name: &str, title: &str, about: &str, mut fields: Value, required: &[&str]| {
        fields["order"] = json!({"type":["integer","string"]});
        fields["project"] = text.clone();
        fields["budget"] = json!({"type":"integer"});
        let mut schema = json!({"type":"object","properties":fields});
        if !required.is_empty() {
            schema["required"] = json!(required);
        }
        let mut item = json!({"name":name,"title":title,"description":about,"inputSchema":schema});
        if name == "pg_find" {
            item["outputSchema"] = json!({"type":"object","required":["matches"],"properties":{
                "matches":{"type":"array","items":{"type":"object","required":["kind"],"properties":{
                    "project":text,"id":text,"kind":text,"path":text,"text":text
                }}}
            }});
        }
        item
    };
    json!([
        tool(
            "pg_open",
            "Open project",
            "Start or continue work. Give the user's full plan and decisions. Returns the brief.",
            json!({"name":text,"goal":text,"steps":texts,"decisions":texts}),
            &[]
        ),
        tool(
            "pg_find",
            "Search memory",
            "Search a question, error, symbol or library. Use in for another project or all for every project.",
            json!({"query":text,"all":flag,"in":text}),
            &["query"]
        ),
        tool(
            "pg_read",
            "Read record or code",
            "Record ID, note or skill path, function, file#Function or file:10-20. Includes callers and tests.",
            json!({"target":text,"graph":{"type":"boolean","description":"Inspect one hop of local record relationships; no file data, grants or changes."}}),
            &["target"]
        ),
        tool(
            "pg_write",
            "Record knowledge",
            "Give one rule, decision+why, error+cause+fix, note or skill (path+text), confirm ID, tell, ask, or question+answer. Answers may be batched.",
            json!({"rule":text,"decision":text,"why":text,"error":text,"cause":text,"fix":text,
                "path":text,"text":text,"append":flag,"confirm":text,"tell":text,"ask":text,
                "question":text,"answer":text,"answers":{"type":"array","items":{"type":"object","properties":{"question":text,"answer":text}}}}),
            &[]
        ),
        tool(
            "pg_run",
            "Run command",
            "Run tests or builds. Use $NAME for stored keys. Returns failures and known fixes.",
            json!({"command":text,"report":{"type":"string","description":"Fresh JUnit XML or SARIF 2.1 file produced by this command (relative path)."}}),
            &["command"]
        ),
        tool(
            "pg_steps",
            "Project steps",
            "List, take or update numbered steps. Edit with text. All includes done and deferred.",
            json!({"take":{"type":"integer"},"drop":steps,"defer":steps,"resume":steps,"reopen":steps,
                "edit":{"type":"integer"},"text":text,"all":flag,"branch":{"type":"string","description":"List only: Git branch name, or @ for current."}}),
            &[]
        ),
        tool(
            "pg_finish",
            "Finish work",
            "Record what was done and what is next. Give completed step numbers and any work left.",
            json!({"summary":text,"done":steps,"left":texts,"check":{"type":"boolean","description":"Require passing tests on unchanged code and matching [branch:NAME] tags before closing."}}),
            &["summary"]
        ),
        tool(
            "pg_ls",
            "List project contents",
            "List projects, notes, code, affected callers, to-dos or due dates.",
            json!({"path":text,"code":flag,"changed":flag,"todo":flag,"due":flag}),
            &[]
        ),
        tool(
            "pg_undo",
            "Review automatic actions",
            "List actions or undo one by number or last.",
            json!({"which":text}),
            &[]
        ),
        tool(
            "pg_batch",
            "Run several calls",
            "Calls as {tool, arguments} or argument arrays. Reads can overlap. Use order for dependencies.",
            json!({"calls":{"type":"array","items":{"anyOf":[{"type":"object"},texts]}}}),
            &["calls"]
        ),
        tool(
            "pg",
            "Other pg commands",
            "CLI arguments without pg, e.g. [\"setup\",\"guide\"] or [\"doctor\"].",
            json!({"args":texts}),
            &["args"]
        )
    ])
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/cli/mcp.rs"]
mod tests;

#[cfg(test)]
mod depth_tests {
    use super::*;

    #[test]
    fn check_options_stay_outside_the_shell_command() {
        assert_eq!(
            command("pg_run", &json!({"report":"test results.xml", "command":"run tests"})).unwrap(),
            ["run", "--report", "test results.xml", "--", "run tests"]
        );
        assert_eq!(command("pg_steps", &json!({"branch":"@"})).unwrap(), ["steps", "--branch", "@"]);
        assert_eq!(
            command("pg_finish", &json!({"summary":"ok", "done":[1, 2], "check":true})).unwrap(),
            ["finish", "ok", "--done", "1,2", "--check"]
        );
    }
}
