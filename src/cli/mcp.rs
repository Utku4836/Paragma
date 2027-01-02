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
use anyhow::Result;
use serde_json::{Value, json};
use std::io::{BufRead, Write};

mod file_edit;
mod file_view;
mod protocol;

use file_view::{Grant as FileGrant, Selection as FileSelection, View as FileView};

#[derive(clap::Args)]
pub struct Args {
    /// The app that starts it (pg setup writes it): with Paragma's hooks in
    /// that app, the brief comes from them and is not said again
    #[arg(long)]
    client: Option<String>,
    /// Permit a specific file representation on the typed local Project file tool; repeat to add another.
    #[arg(long = "file-access", value_enum, requires = "file_ref")]
    file_access: Vec<FileView>,
    /// Exact stable managed file reference for the local Project file tool (requires -p and --file-access).
    #[arg(long, requires = "file_access")]
    file_ref: Vec<String>,
    /// Explicit origin-only permission, e.g. annotate=file:n1:<id>. Repeat for each operation and reference.
    #[arg(long, value_name = "OPERATION=REFERENCE")]
    file_mutation: Vec<String>,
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
                        Some((_, grant)) if catalog && grant.active() && serde_json::from_value::<file_view::CatalogSelection>(params["arguments"].clone()).is_ok() => {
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
                        file_view::capabilities(&file_grant.views());
                    if edit_grant.active() {
                        result["capabilities"]["experimental"]["paragma/files"]["mutation"] = edit_grant.capabilities();
                    }
                } else if method == "tools/list"
                    && let Some(tools) = result["tools"].as_array_mut()
                {
                    if file_grant.active() {
                        tools.push(file_view::catalog_schema());
                        tools.push(json!({"name":"pg_file_read","description":"Read an explicitly granted representation of one managed file in the pinned project.",
                        "annotations":{"readOnlyHint":true,"openWorldHint":false},"inputSchema":file_view::selection_schema(&file_grant.views())}));
                    }
                    if edit_grant.active() {
                        tools.extend(file_edit::tools());
                    }
                }
            }
            say(&out, &protocol::format(r, msg["method"].as_str().unwrap_or(""), modern, legacy))?;
        }
    }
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
        && let Ok(data) = file_view::from_local(project, &s)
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
    if name == "pg_batch" {
        return match batch_commands(&params["arguments"]) {
            Ok(commands) => {
                if commands.iter().any(|member| super::owner_only_args(member)) {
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
            if super::owner_only_args(&argv) {
                return error(
                    id,
                    -32602,
                    "Access configuration and unrestricted project graphs are local owner operations, not a project MCP tool",
                );
            }
            if super::private_user_args(&argv) {
                return error(id, -32602, "User is available through the local CLI, not project MCP");
            }
            // a page of its own has no list of matches beside it
            if name == "pg_find" && params["arguments"]["summary"].as_bool() != Some(true) {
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
                    "instructions": if local_edits { format!("{}\nUse expected state and the exact pinned Project for local file edits.",crate::skills::MCP) } else {instructions(cx,hooked)},
                }),
            )
        }
        "server/discover" => ok(
            id,
            json!({"supportedVersions":[protocol::CURRENT],
            "capabilities":protocol::capabilities(),"_meta":{"io.modelcontextprotocol/serverInfo":protocol::info()},
            "instructions":crate::skills::MCP}),
        ),
        "ping" => ok(id, json!({})),
        "tools/list" => ok(id, json!({ "tools": protocol::listed_tools() })),
        "prompts/list" | "prompts/get" => protocol::prompts(cx, id, msg),
        "tools/call" => call(&cx.cwd, id, &msg["params"]),
        _ => error(id, -32601, &format!("no method {method:?}")),
    })
}

/// How to use Paragma, and the brief of the project linked to the folder
/// (unless the app's hooks give it: the agent would read it twice).
fn instructions(cx: &Context, hooked: bool) -> String {
    let how = crate::skills::MCP;
    let brief = match &cx.project {
        Some(_) if hooked => "\n\nParagma's hooks give this conversation the project's brief at its start.".to_string(),
        // (nothing unasked in manual mode)
        Some(project) if crate::settings::Settings::load(&cx.home).mode == "manual" => {
            format!("\n\nThis folder's project is {}: pg_open gives its brief.", project.name)
        }
        Some(project) => {
            let (code, text) = pg(&cx.cwd, &["--project".into(), project.name.clone(), "open".into()]);
            if code == 0 { format!("\n\nThe brief of this folder's project (pg open):\n{text}") } else { String::new() }
        }
        None => "\n\nNo project is linked to this folder: pg_open with a name starts or continues one.".to_string(),
    };
    format!("{how}{brief}")
}

/// Runs pg itself with these arguments, in the folder the server was
/// started in: its exit code and what it printed.
fn pg(cwd: &std::path::Path, argv: &[String]) -> (i32, String) {
    super::batch::pg_for_project_mcp(cwd, argv)
}

fn s(v: &Value, key: &str) -> Option<String> {
    match &v[key] {
        Value::String(x) if !x.is_empty() => Some(x.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Some clients write a switch as text.
fn yes(v: &Value, key: &str) -> bool {
    v[key].as_bool() == Some(true) || v[key].as_str().is_some_and(|x| x.eq_ignore_ascii_case("true"))
}

fn list(v: &Value, key: &str) -> Vec<String> {
    match &v[key] {
        Value::Number(n) => vec![n.to_string()],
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
            if yes(a, "all") {
                v.push("--all".into());
            }
            flag(&mut v, "--in", s(a, "in"));
            if yes(a, "summary") {
                v.push("--summary".into());
            }
        }
        "pg_read" => {
            if yes(a, "graph") {
                let target = a["target"].as_str()?;
                v.extend(["link".into(), "--records-only".into(), format!("--graph={target}")]);
            } else {
                v.push("read".into());
                v.push(s(a, "target")?);
            }
        }
        "pg_write" => {
            v.push("write".into());
            // what does not go together is refused by the command itself, as
            // on the command line: nothing given here is left out in silence
            match s(a, "path") {
                Some(path) => v.push(path),
                None if s(a, "text").is_some() => return None,
                None => {}
            }
            v.extend(s(a, "text"));
            for (key, f) in [
                ("rule", "--rule"),
                ("decision", "--decision"),
                ("error", "--error"),
                ("confirm", "--confirm"),
                ("tell", "--tell"),
                ("ask", "--ask"),
                ("question", "--answer"),
                ("why", "--why"),
                ("supersedes", "--supersedes"),
                ("cause", "--cause"),
                ("fix", "--fix"),
                ("description", "--description"),
                ("title", "--title"),
            ] {
                flag(&mut v, f, s(a, key));
            }
            if yes(a, "append") {
                v.push("--append".into());
            }
            if yes(a, "replace") {
                v.push("--replace".into());
            }
            v.extend(s(a, "answer"));
            for q in list(a, "asked") {
                flag(&mut v, "--asked", Some(q));
            }
            if v.len() == 1 {
                return None;
            }
        }
        "pg_run" => {
            v.push("run".into());
            flag(&mut v, "--report", s(a, "report"));
            flag(&mut v, "--keys", s(a, "keys"));
            flag(&mut v, "--measure", s(a, "measure"));
            v.push("--".into());
            v.push(s(a, "command")?);
        }
        "pg_steps" => {
            v.push("steps".into());
            flag(&mut v, "--branch", s(a, "branch"));
            flag(&mut v, "--take", s(a, "take"));
            for (key, f) in [
                ("done", "--done"),
                ("drop", "--drop"),
                ("defer", "--defer"),
                ("resume", "--resume"),
                ("reopen", "--reopen"),
                ("move", "--move"),
                ("ask_first", "--ask-first"),
            ] {
                flag(&mut v, f, numbers(key));
            }
            flag(&mut v, "--after", s(a, "after"));
            if let Some(n) = s(a, "edit") {
                flag(&mut v, "--edit", Some(n));
                v.push(s(a, "text")?);
            }
            if yes(a, "all") {
                v.push("--all".into());
            }
        }
        "pg_finish" => {
            v.push("finish".into());
            v.push(s(a, "summary")?);
            flag(&mut v, "--done", numbers("done"));
            if yes(a, "check") {
                v.push("--check".into());
            }
            for l in list(a, "left") {
                flag(&mut v, "--left", Some(l));
            }
        }
        "pg_ls" => {
            v.push("ls".into());
            v.extend(s(a, "path"));
            for (key, f) in [
                ("code", "--code"),
                ("changed", "--changed"),
                ("todo", "--todo"),
                ("due", "--due"),
                ("review", "--review"),
            ] {
                if yes(a, key) {
                    v.push(f.into());
                }
            }
        }
        "pg_undo" => {
            v.push("undo".into());
            // without which: only listed
            v.push(s(a, "which").unwrap_or_else(|| "--list".into()));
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
            "Call this first. Returns where the project stands: goal, steps, rules, what waits. With name and goal it starts a project; give the whole plan as steps.",
            json!({"name":text,"goal":text,"steps":texts,"decisions":texts}),
            &[]
        ),
        tool(
            "pg_find",
            "Search memory",
            "Search memory and code by words and meaning, in any language: a topic, an error line, a function, a library. in: another project; all: every project; summary: where a topic stands now, on one page.",
            json!({"query":text,"all":flag,"in":text,"summary":flag}),
            &["query"]
        ),
        tool(
            "pg_read",
            "Read record or code",
            "One thing in full: a record by id (d4, r2, e1, n7), a note or skill by path, a function with its callers and tests, file#Function or file:10-20.",
            json!({"target":text,"graph":{"type":"boolean","description":"Inspect one hop of local record relationships; no file data, grants or changes."}}),
            &["target"]
        ),
        tool(
            "pg_write",
            "Record knowledge",
            "Keep one thing: a decision (one sentence) with why, a rule, an error with cause and fix, or a note or skill as path and text. supersedes: ids it replaces (d2,d9). confirm: an id, goal or step:4 that still holds. tell: a line for the other conversations. ask, or question with answer: what waits on the user. description: what a note or file is about. title with path (an id, d5): a short title for a record that has a long one.",
            json!({"rule":text,"decision":text,"why":text,"supersedes":text,"error":text,"cause":text,"fix":text,
                "path":text,"text":text,"append":flag,"replace":{"type":"boolean","description":"Replace a text even where that drops rules, steps or handoffs."},"confirm":text,"tell":text,"ask":text,
                "question":text,"answer":text,"description":text,"title":text,
                "asked":{"type":"array","items":{"type":"string"},"maxItems":4,"description":"How the user would bring it up, in their words and language: two short sentences. With path (an id, d5) for a record that is there."}}),
            &[]
        ),
        tool(
            "pg_run",
            "Run command",
            "Run a test, build or other command: new and old failures told apart, flaky tests named, known fixes given. $NAME puts in a stored key; keys: names for a program that reads them itself. measure: a name to keep the numbers it prints under, told against the last time.",
            json!({"command":text,"keys":text,"measure":text,"report":{"type":"string","description":"Fresh JUnit XML or SARIF 2.1 file produced by this command (relative path)."}}),
            &["command"]
        ),
        tool(
            "pg_steps",
            "Project steps",
            "The numbered steps of the plan. take one before you work on it, done when it is checked; defer, resume, reopen, drop; edit with text; move with after (a step's number, end or none) for the order; ask_first for steps the user wants to be asked about before they start. all: the done and deferred too.",
            json!({"take":{"type":"integer"},"done":steps,"drop":steps,"defer":steps,"resume":steps,"reopen":steps,
                "move":steps,"after":text,"ask_first":steps,
                "edit":{"type":"integer"},"text":text,"all":flag,"branch":{"type":"string","description":"List only: Git branch name, or @ for current."}}),
            &[]
        ),
        tool(
            "pg_finish",
            "Finish work",
            "A handoff for the next conversation, when the user asks for one: what was done and what is next, the numbers of the steps done, what is left.",
            json!({"summary":text,"done":steps,"left":texts,"check":{"type":"boolean","description":"Require passing tests on unchanged code and matching [branch:NAME] tags before closing."}}),
            &["summary"]
        ),
        tool(
            "pg_ls",
            "List project contents",
            "What there is: projects, notes, or a folder. code: the map of the code. changed: what the change reaches, callers and tests. review: what may be out of date, for the user to settle. todo, due.",
            json!({"path":text,"code":flag,"changed":flag,"todo":flag,"due":flag,"review":flag}),
            &[]
        ),
        tool(
            "pg_undo",
            "Undo changes to memory",
            "The changes to memory, listed; which: a number, or last, takes one back (files, folder links and skill copies). Only the user takes out a whole project.",
            json!({"which":text}),
            &[]
        ),
        tool(
            "pg_batch",
            "Run several calls",
            "Several calls at once, as {tool, arguments} or argument arrays. Reads run side by side; a change waits for the ones before it.",
            json!({"calls":{"type":"array","items":{"anyOf":[{"type":"object"},texts]}}}),
            &["calls"]
        ),
        tool(
            "pg",
            "Other pg commands",
            "Any other pg command, as its arguments without pg: [\"setup\",\"guide\"], [\"write\",\"--secret\",\"Build Key\"], [\"write\",\"--help\"].",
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
            command("pg_steps", &json!({"move":[4],"after":"end"})).unwrap(),
            ["steps", "--move", "4", "--after", "end"]
        );
        assert_eq!(command("pg_write", &json!({"path":"d5","title":"Refund window"})).unwrap().len(), 4);
        assert_eq!(command("pg_steps", &json!({"done":[3, 4]})).unwrap(), ["steps", "--done", "3,4"]);
        assert_eq!(command("pg_ls", &json!({"review":true})).unwrap(), ["ls", "--review"]);
        assert_eq!(
            command("pg_run", &json!({"command":"sh build.sh", "keys":"BUILD_KEY"})).unwrap(),
            ["run", "--keys", "BUILD_KEY", "--", "sh build.sh"]
        );
        assert_eq!(
            command("pg_write", &json!({"decision":"Monthly", "supersedes":"d2,d9"})).unwrap(),
            ["write", "--decision", "Monthly", "--supersedes", "d2,d9"]
        );
        assert_eq!(
            command("pg_finish", &json!({"summary":"ok", "done":[1, 2], "check":true})).unwrap(),
            ["finish", "ok", "--done", "1,2", "--check"]
        );
    }
}
